//! Most frames reuse an earlier check of the session. A change to the account, the
//! session or the grant must still take effect before the next frame.
use super::log_authorization_regressions::{connect, frame};
use super::telemetry::{Broadcast, TELEMETRY};
use super::telemetry_tests::{complete_service, inventory, metrics};
use super::{
    broadcast_live_event, broadcast_pending_actions, handle_issue_ws_ticket, handle_websocket,
    issue_ws_ticket_for_session, PeerIp,
};
use crate::auth::{AuthUser, PeerPrincipal};
use crate::peers::{PeerListenerRuntime, PeerRuntime};
use af_db::peers::{AccessLevel, AccessMap};
use af_models::api_services::ServiceStatusItem;
use af_models::live_events::LiveEvent;
use af_models::PackageProgressEvent;
use axum::{http::HeaderMap, routing::get, Extension, Router};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;

fn isolated(name: &str) -> bool {
    let name = format!("ws::authorization_tests::{name}");
    if std::env::var("AF_WS_AUTH_CHILD").as_deref() == Ok(name.as_str()) {
        return true;
    }
    crate::test_subprocess::run_exact_test(&name, "AF_WS_AUTH_CHILD", &name);
    false
}

struct Fixture {
    root: PathBuf,
    address: std::net::SocketAddr,
    /// Not one of the server's own connections: it stands for another process, such
    /// as the `af` command.
    other: rusqlite::Connection,
}

impl Fixture {
    async fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ws-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let database = root.join("fixture.sqlite");
        for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
            std::env::set_var(key, &database);
        }
        std::env::set_var("AETHERFLOW_DISABLE_HOST_ENV_FILE", "1");
        std::env::set_var("AETHERFLOW_SKIP_ENV_FILES", "1");
        std::env::set_var("AETHERFLOW_MASTER_CREDS_FILE", root.join("missing-creds"));
        af_db::init_db().unwrap();
        let other = rusqlite::Connection::open(&database).unwrap();
        other.busy_timeout(Duration::from_secs(3)).unwrap();
        other
            .execute_batch(
                "INSERT INTO users(id, username, role) VALUES (1, 'fixture-admin', 'admin');
                 INSERT INTO users(id, username, role, account_type)
                 VALUES (2, 'fixture-peer', 'admin', 'peer');
                 INSERT INTO active_sessions(jti, user_id, expires_at)
                 VALUES ('fixture-session', 1, datetime('now', '+1 hour'));
                 INSERT INTO peer_links(id, name, wg_pubkey, tunnel_ip, endpoint, wg_port, state,
                                        created_at, updated_at)
                 VALUES ('link', 'fixture', 'key', '192.0.2.1', '192.0.2.2', 51821, 'active', '', '');
                 INSERT INTO peer_grants(id, link_id, run_as_user_id, access, token_hash, created_by,
                                         created_at)
                 VALUES ('grant', 'link', 2, '{}', 'hash', 'fixture', '');",
            )
            .unwrap();
        set_service(complete_service());
        send_metrics().await;

        let peer = Router::new()
            .route("/peer", get(handle_websocket))
            .layer(Extension(peer_principal()))
            .layer(Extension(PeerListenerRuntime(PeerRuntime::global())));
        let router = Router::new()
            .route("/ws", get(handle_websocket))
            .merge(peer);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            root,
            address,
            other,
        }
    }

    fn commit(&self, sql: &str) {
        assert_eq!(self.other.execute(sql, []).unwrap(), 1, "{sql}");
    }

    fn grant(&self, access: AccessMap) {
        let access = access.to_json().unwrap();
        self.commit(&format!("UPDATE peer_grants SET access = '{access}'"));
    }

    async fn open(&self, path: &str, ticket: &str) -> TcpStream {
        let (stream, header) = connect(self.address, &format!("{path}?ticket={ticket}")).await;
        assert!(header.starts_with("HTTP/1.1 101"), "{header}");
        stream
    }

    async fn open_as_admin(&self) -> TcpStream {
        let ticket = issue_ws_ticket_for_session(1, "fixture-session", "");
        self.open("/ws", &ticket).await
    }

    async fn open_as_peer(&self) -> TcpStream {
        let user = AuthUser {
            user_id: 2,
            username: "fixture-peer".into(),
            role: "admin".into(),
            jti: "peer-grant:grant".into(),
            plugin_id: None,
            plugin_scopes: Vec::new(),
        };
        let response = handle_issue_ws_ticket(
            Extension(user),
            Some(Extension(peer_principal())),
            Some(Extension(PeerListenerRuntime(PeerRuntime::global()))),
            PeerIp(None),
            HeaderMap::new(),
        )
        .await;
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        self.open("/peer", body["ticket"].as_str().unwrap()).await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn peer_principal() -> PeerPrincipal {
    PeerPrincipal {
        link_id: "link".into(),
        link_name: "fixture".into(),
        local_server: "local".into(),
        grant_id: "grant".into(),
        run_as_user_id: 2,
        run_as_username: "fixture-peer".into(),
        // Only the grant in the database may decide what is sent.
        access: AccessMap::read_only_all(),
        origin_operator: None,
        request_id: "request".into(),
    }
}

fn set_service(service: ServiceStatusItem) {
    let mut services = TELEMETRY.services.lock().unwrap();
    services.store(inventory(service), Instant::now());
}

async fn send_metrics() {
    TELEMETRY.collect_metrics(|| Some(metrics(12.5))).await;
}

/// The next frame of any kind, or `None` when the server closes instead.
async fn next_message(stream: &mut TcpStream) -> Option<Value> {
    let (opcode, body) = frame(stream).await;
    (opcode != 8).then(|| serde_json::from_str(&body).unwrap())
}

/// The data of the next metrics frame, or `None` when the server closes instead.
async fn next_metrics(stream: &mut TcpStream) -> Option<Value> {
    loop {
        let mut message = next_message(stream).await?;
        if message["type"] == "METRICS_UPDATE" {
            return Some(message["data"].take());
        }
    }
}

async fn send_and_receive(stream: &mut TcpStream) -> Option<Value> {
    send_metrics().await;
    next_metrics(stream).await
}

/// Only the full list has the exit code of the last job.
fn exit_code(data: &Value) -> Option<&Value> {
    assert_eq!(data["services"]["Fixture"]["status"], "running", "{data}");
    data["services"]["Fixture"]["last_job"].get("exit_code")
}

#[tokio::test]
async fn an_account_change_applies_before_the_next_frame() {
    if !isolated("an_account_change_applies_before_the_next_frame") {
        return;
    }
    let fixture = Fixture::new().await;
    let mut admin = fixture.open_as_admin().await;
    let first = next_metrics(&mut admin).await.unwrap();
    assert!(exit_code(&first).is_some());
    let second = send_and_receive(&mut admin).await.unwrap();
    assert!(second.get("services").is_none(), "{second}");

    fixture.commit("UPDATE users SET role = 'user' WHERE id = 1");
    let demoted = send_and_receive(&mut admin).await.unwrap();
    assert!(exit_code(&demoted).is_none());

    fixture.commit("DELETE FROM active_sessions WHERE jti = 'fixture-session'");
    assert_eq!(send_and_receive(&mut admin).await, None);
}

#[tokio::test]
async fn an_account_change_applies_before_the_next_event() {
    if !isolated("an_account_change_applies_before_the_next_event") {
        return;
    }
    let progress = |line: &str| {
        broadcast_live_event(&LiveEvent::PackageProgress(PackageProgressEvent {
            package_id: "fixture".into(),
            status: "updating".into(),
            line: line.into(),
            ..Default::default()
        }));
    };
    let fixture = Fixture::new().await;
    let mut admin = fixture.open_as_admin().await;
    next_metrics(&mut admin).await.unwrap();
    broadcast_pending_actions(2);
    let approvals = next_message(&mut admin).await.unwrap();
    assert_eq!(
        approvals,
        json!({"type": "PENDING_ACTIONS", "data": {"total": 2}})
    );
    progress("installer output");
    let full = next_message(&mut admin).await.unwrap();
    assert_eq!(full["line"], "installer output");

    fixture.commit("UPDATE users SET role = 'user' WHERE id = 1");
    broadcast_pending_actions(3);
    progress("more installer output");
    let reduced = next_message(&mut admin).await.unwrap();
    assert_eq!(reduced["type"], "package:progress");
    assert_eq!(reduced["line"], "Updating application.");

    fixture.commit("DELETE FROM active_sessions WHERE jti = 'fixture-session'");
    progress("even more installer output");
    assert_eq!(next_message(&mut admin).await, None);
}

#[tokio::test]
async fn a_session_that_ends_by_itself_gets_no_further_frame() {
    if !isolated("a_session_that_ends_by_itself_gets_no_further_frame") {
        return;
    }
    let fixture = Fixture::new().await;
    let end = chrono::Utc::now().timestamp() + 2;
    fixture.commit(&format!("UPDATE active_sessions SET expires_at = {end}"));
    let mut admin = fixture.open_as_admin().await;
    assert!(next_metrics(&mut admin).await.is_some());
    // Nothing is written meanwhile, and the check that repeats every 5 s is not due.
    while chrono::Utc::now().timestamp() < end {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(send_and_receive(&mut admin).await, None);
}

#[tokio::test]
async fn a_grant_change_applies_before_the_next_frame() {
    if !isolated("a_grant_change_applies_before_the_next_frame") {
        return;
    }
    let fixture = Fixture::new().await;
    let access = |services, marketplace| AccessMap {
        services,
        marketplace,
        network: AccessLevel::Read,
        ..Default::default()
    };
    fixture.grant(access(AccessLevel::Read, AccessLevel::None));
    let mut peer = fixture.open_as_peer().await;
    let first = next_metrics(&mut peer).await.unwrap();
    assert!(exit_code(&first).is_none());

    // The list did not change, but this server may now see more or less of it.
    fixture.grant(access(AccessLevel::Read, AccessLevel::Read));
    let more = send_and_receive(&mut peer).await.unwrap();
    assert!(exit_code(&more).is_some());
    fixture.grant(access(AccessLevel::None, AccessLevel::Read));
    let nothing = send_and_receive(&mut peer).await.unwrap();
    assert_eq!(nothing.get("services"), Some(&Value::Null));
    let still_nothing = send_and_receive(&mut peer).await.unwrap();
    assert!(still_nothing.get("services").is_none());
    fixture.grant(access(AccessLevel::Read, AccessLevel::Read));
    let again = send_and_receive(&mut peer).await.unwrap();
    assert!(exit_code(&again).is_some());

    fixture.commit("UPDATE peer_grants SET revoked_at = datetime('now')");
    assert_eq!(send_and_receive(&mut peer).await, None);
}

#[tokio::test]
async fn a_client_that_falls_behind_still_gets_a_changed_list() {
    if !isolated("a_client_that_falls_behind_still_gets_a_changed_list") {
        return;
    }
    let fixture = Fixture::new().await;
    let mut admin = fixture.open_as_admin().await;
    assert!(next_metrics(&mut admin).await.is_some());

    set_service(ServiceStatusItem {
        status: "stopped".into(),
        ..complete_service()
    });
    // Nothing here waits, so the client cannot read the frame with the change before
    // the others push it out of the queue.
    let event = Broadcast::Event(r#"{"type":"EXAMPLE"}"#.into());
    let missed = Broadcast::Metrics(Arc::new(metrics(99.0)));
    for message in std::iter::once(missed).chain(std::iter::repeat_n(event, 300)) {
        TELEMETRY.broadcast.send(message).unwrap();
    }
    let data = send_and_receive(&mut admin).await.unwrap();
    assert_eq!(data["system"]["cpu_usage"], 12.5);
    assert_eq!(data["services"]["Fixture"]["status"], "stopped");
}
