use super::Telemetry;
use af_models::api_services::{
    ServiceComponentStatus, ServiceInventory, ServiceStatusItem, TelemetryUpdate,
};
use af_models::live_events::LiveEvent;
use af_models::{PackageJobOutcomeRecord, SystemMetrics};
use serde_json::{json, Value};
use std::future::Future;
use std::sync::{mpsc, Arc};
use std::task::Poll;
use std::time::Duration;
use tokio::sync::{broadcast, oneshot};

/// Everything the server broadcasts from now on, before it is reduced for each viewer.
pub(crate) fn subscribe_to_live_events() -> broadcast::Receiver<String> {
    super::telemetry::TELEMETRY.broadcast.subscribe()
}

pub(crate) async fn broadcast_metrics(cpu_usage: f64) {
    super::telemetry::TELEMETRY
        .collect_metrics(move || Some(metrics(cpu_usage)))
        .await;
}

pub(crate) fn readable_by_account(message: &str, admin: bool) -> Option<String> {
    super::websocket_message_for_session(message.into(), admin)
}

pub(crate) fn readable_by_peer(message: &str, access: &af_db::peers::AccessMap) -> Option<String> {
    super::websocket_message_for_peer_session(message.into(), access)
}

fn inventory(item: ServiceStatusItem) -> ServiceInventory {
    ServiceInventory::from([("Fixture".to_string(), item)])
}

fn service(status: &str) -> ServiceInventory {
    inventory(ServiceStatusItem {
        id: "fixture".into(),
        status: status.into(),
        ..Default::default()
    })
}

fn metrics_update(event: LiveEvent) -> TelemetryUpdate {
    match event {
        LiveEvent::Metrics { data } => *data,
        other => panic!("not a metrics update: {other:?}"),
    }
}

fn metrics(cpu_usage: f64) -> SystemMetrics {
    SystemMetrics {
        cpu_usage,
        ..Default::default()
    }
}

/// Every field is set and named here on purpose. A new field does not compile until
/// this test says whether viewers may see it.
fn complete_service() -> ServiceStatusItem {
    ServiceStatusItem {
        id: "fixture".into(),
        status: "running".into(),
        uptime: "2d".into(),
        version: "1.2.3".into(),
        managed_by: "systemd".into(),
        process: "fixture.service".into(),
        default_port: 8080,
        active_port: 18080,
        api_key: "PRIVATE-KEY".into(),
        internal_domain: "fixture.home.test".into(),
        public_domain: "fixture.example.test".into(),
        external_access_enabled: true,
        tls_enabled: true,
        web_path: "/web".into(),
        launch_url: Some("https://fixture.example.test/web".into()),
        launch_scope: Some("public".into()),
        web_scheme: "https".into(),
        bind_scope: "loopback".into(),
        control_scope: "system".into(),
        components: vec![ServiceComponentStatus {
            unit: "fixture.service".into(),
            role: "main".into(),
            status: "running".into(),
            configured: true,
        }],
        units: vec!["fixture.service".into()],
        installed_version: "1.2.3".into(),
        latest_version: "1.3.0".into(),
        update_available: true,
        update_checked_at: "2026-12-01T00:00:00Z".into(),
        update_url: "https://releases.example.test/1.3.0".into(),
        update_error: "PRIVATE path /etc/fixture".into(),
        job_status: "updating".into(),
        job_id: "job-2".into(),
        progress: 40,
        log_line: "PRIVATE installer output".into(),
        started_at: "2026-12-01T00:01:00Z".into(),
        last_job: Some(PackageJobOutcomeRecord {
            job_id: "job-1".into(),
            package_id: "fixture".into(),
            action: "update".into(),
            status: "failed".into(),
            message: "PRIVATE message".into(),
            started_at: "2026-11-30T00:00:00Z".into(),
            finished_at: "2026-11-30T00:01:00Z".into(),
            failed_stage: Some("PRIVATE stage".into()),
            exit_code: Some(7),
            sanitized_summary: Some("PRIVATE summary".into()),
            expected_target_version: Some("1.3.0".into()),
            achieved_version: Some("1.2.3".into()),
            recovery_state: Some("PRIVATE state".into()),
        }),
    }
}

#[tokio::test]
async fn viewers_receive_exactly_the_allowed_service_fields() {
    let telemetry = Arc::new(Telemetry::new());
    let refresh = telemetry
        .try_start_service_refresh(|| Ok(inventory(complete_service())))
        .unwrap();
    watchdog(refresh).await.unwrap();
    let message = telemetry.metrics_message(&metrics(12.5)).unwrap();

    let viewer = super::websocket_message_for_session(message.clone(), false).unwrap();
    assert!(!viewer.contains("PRIVATE"), "{viewer}");
    let viewer: Value = serde_json::from_str(&viewer).unwrap();
    assert_eq!(
        viewer["data"]["services"],
        json!({"Fixture": {
            "id": "fixture",
            "status": "running",
            "uptime": "2d",
            "version": "1.2.3",
            "managed_by": "systemd",
            "process": "fixture.service",
            "default_port": 8080,
            "active_port": 18080,
            "internal_domain": "fixture.home.test",
            "public_domain": "fixture.example.test",
            "external_access_enabled": true,
            "tls_enabled": true,
            "web_path": "/web",
            "launch_url": "https://fixture.example.test/web",
            "launch_scope": "public",
            "web_scheme": "https",
            "bind_scope": "loopback",
            "control_scope": "system",
            "components": [{
                "unit": "fixture.service", "role": "main", "status": "running", "configured": true
            }],
            "units": ["fixture.service"],
            "installed_version": "1.2.3",
            "latest_version": "1.3.0",
            "update_available": true,
            "update_checked_at": "2026-12-01T00:00:00Z",
            "update_url": "https://releases.example.test/1.3.0",
            "update_error": "Update status could not be confirmed",
            "job_status": "updating",
            "job_id": "job-2",
            "progress": 40,
            "log_line": "Updating application.",
            "started_at": "2026-12-01T00:01:00Z",
            "last_job": {
                "job_id": "job-1",
                "package_id": "fixture",
                "action": "update",
                "status": "failed",
                "started_at": "2026-11-30T00:00:00Z",
                "finished_at": "2026-11-30T00:01:00Z",
                "expected_target_version": "1.3.0",
                "achieved_version": "1.2.3"
            }
        }})
    );
    // The metrics are the same for everyone.
    let admin = super::websocket_message_for_session(message.clone(), true).unwrap();
    let admin: Value = serde_json::from_str(&admin).unwrap();
    assert_eq!(viewer["data"]["system"], admin["data"]["system"]);
    assert_eq!(
        admin["data"]["services"]["Fixture"]["last_job"]["exit_code"],
        7
    );

    // The dashboard reads the reduced frame with the same type as the full one.
    let decoded = metrics_update(serde_json::from_value(viewer).unwrap());
    let services = decoded.services.unwrap();
    assert_eq!(services["Fixture"].active_port, 18080);
    assert_eq!(services["Fixture"].api_key, "");
    let last_job = services["Fixture"].last_job.as_ref().unwrap();
    assert_eq!(
        (last_job.status.as_str(), last_job.exit_code),
        ("failed", None)
    );

    // A paired server without access to the services gets null in their place.
    let access = af_db::peers::AccessMap {
        network: af_db::peers::AccessLevel::Read,
        ..Default::default()
    };
    let peer = super::websocket_message_for_peer_session(message, &access).unwrap();
    let peer = metrics_update(serde_json::from_str(&peer).unwrap());
    assert_eq!(peer.services, None);
    assert_eq!(peer.system.cpu_usage, 12.5);
}

#[tokio::test]
async fn the_metrics_frame_keeps_its_wire_format() {
    let telemetry = Arc::new(Telemetry::new());
    let system = metrics(12.5);
    let frame = |telemetry: &Telemetry| -> Value {
        serde_json::from_str(&telemetry.metrics_message(&system).unwrap()).unwrap()
    };
    assert_eq!(
        frame(&telemetry),
        json!({"type": "METRICS_UPDATE", "data": {"system": system, "services": null}})
    );
    let services = inventory(complete_service());
    let expected =
        json!({"type": "METRICS_UPDATE", "data": {"system": system, "services": services}});
    let refresh = telemetry
        .try_start_service_refresh(move || Ok(services))
        .unwrap();
    watchdog(refresh).await.unwrap();
    assert_eq!(frame(&telemetry), expected);
}

#[test]
fn ordinary_and_plugin_services_frames_do_not_expose_update_diagnostics() {
    let frame = json!({"type":"METRICS_UPDATE", "data":{"services": {
        "Fixture": {"id":"fixture", "status":"running", "update_error":"SYNTHETIC_PRIVATE_DIAGNOSTIC /etc/private/config"}
    }}});
    let serialized = super::websocket_message_for_session(frame.to_string(), false).unwrap();
    assert!(!serialized.contains("SYNTHETIC_PRIVATE_DIAGNOSTIC"));
    let safe: Value = serde_json::from_str(&serialized).unwrap();
    assert_eq!(
        safe["data"]["services"]["Fixture"]["update_error"],
        "Update status could not be confirmed"
    );
    assert_eq!(safe["data"]["services"]["Fixture"]["status"], "running");
}

#[test]
fn admin_ws_metrics_and_marketplace_snapshot_redacts_diagnostic_secrets() {
    let frame = json!({
        "type": "METRICS_UPDATE",
        "data": {
            "services": {
                "sonarr": {
                    "id": "sonarr",
                    "status": "running",
                    "log_line": "Starting service with admin_passwd=supersecretpassword123",
                    "last_job": {
                        "job_id": "job-1",
                        "action": "update",
                        "status": "failed",
                        "message": "failed with auth_token=secret_auth_token_999",
                        "sanitized_summary": "failure details: db_secret=secret_db_pass_888",
                        "error": "encountered rclone_rc_pass=super_secret_rc_pass",
                        "output": "curl -H 'Authorization: Bearer my_super_secret_bearer_token'"
                    }
                }
            }
        }
    });
    let serialized = super::websocket_message_for_session(frame.to_string(), true).unwrap();
    assert!(!serialized.contains("supersecretpassword123"));
    assert!(!serialized.contains("secret_auth_token_999"));
    assert!(!serialized.contains("secret_db_pass_888"));
    assert!(!serialized.contains("super_secret_rc_pass"));
    assert!(!serialized.contains("my_super_secret_bearer_token"));
    assert!(serialized.contains("[REDACTED]"));
}

#[tokio::test]
async fn failed_service_snapshot_preserves_known_inventory_until_recovery() {
    let telemetry = Arc::new(Telemetry::new());
    let services = |telemetry: &Telemetry| {
        let frame = telemetry.metrics_message(&metrics(12.0)).unwrap();
        metrics_update(serde_json::from_str(&frame).unwrap()).services
    };
    let known = service("running");
    let refresh = telemetry
        .try_start_service_refresh({
            let known = known.clone();
            move || Ok(known)
        })
        .unwrap();
    watchdog(refresh).await.unwrap();
    telemetry.services.lock().unwrap().last_finished = None;
    let failed = telemetry
        .try_start_service_refresh(|| anyhow::bail!("journal unavailable"))
        .unwrap();
    watchdog(failed).await.unwrap();
    assert_eq!(services(&telemetry), Some(known));
    telemetry.services.lock().unwrap().last_finished = None;
    let recovered = service("stopped");
    let refresh = telemetry
        .try_start_service_refresh({
            let recovered = recovered.clone();
            move || Ok(recovered)
        })
        .unwrap();
    watchdog(refresh).await.unwrap();
    assert_eq!(services(&telemetry), Some(recovered));
    let initial = Arc::new(Telemetry::new());
    watchdog(
        initial
            .try_start_service_refresh(|| anyhow::bail!("journal unavailable"))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(services(&initial), None);
}

async fn watchdog<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("telemetry operation did not make progress")
}

async fn receive_message(receiver: &mut broadcast::Receiver<String>) -> Value {
    let text = watchdog(receiver.recv()).await.expect("broadcast closed");
    serde_json::from_str(&text).expect("valid telemetry JSON")
}

#[tokio::test]
async fn a_missing_reading_sends_no_frame_and_keeps_the_last_values() {
    let telemetry = Telemetry::new();
    let mut receiver = telemetry.broadcast.subscribe();
    telemetry.collect_metrics(|| None).await;
    assert!(receiver.is_empty());
    assert!(telemetry.cached_snapshot().is_none());

    telemetry.collect_metrics(|| Some(metrics(12.0))).await;
    let sent = receive_message(&mut receiver).await;
    telemetry.collect_metrics(|| None).await;
    assert!(receiver.is_empty());
    let snapshot: Value = serde_json::from_str(&telemetry.cached_snapshot().unwrap()).unwrap();
    assert_eq!(snapshot, sent);
}

#[test]
fn stalled_services_do_not_block_metrics_or_initial_snapshot() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .expect("test runtime");
    runtime.block_on(assert_stalled_services_do_not_block_metrics_or_initial_snapshot());
}

async fn assert_stalled_services_do_not_block_metrics_or_initial_snapshot() {
    let telemetry = Arc::new(Telemetry::new());
    let mut receiver = telemetry.broadcast.subscribe();
    let (started_sender, started_receiver) = oneshot::channel();
    let (release_sender, release_receiver) = mpsc::channel();
    let service_value = inventory(complete_service());
    let expected_services = json!(service_value);
    let refresh = telemetry
        .try_start_service_refresh(move || {
            started_sender.send(()).expect("start receiver open");
            release_receiver.recv().expect("release sender open");
            Ok(service_value)
        })
        .expect("first scan starts");
    watchdog(started_receiver).await.expect("scan started");

    for _attempt in 0..32 {
        assert!(telemetry
            .try_start_service_refresh(|| panic!("overlapping scan started"))
            .is_none());
    }

    let snapshot = telemetry.initial_snapshot();
    tokio::pin!(snapshot);
    assert!(matches!(futures::poll!(&mut snapshot), Poll::Pending));

    let metrics_loop =
        tokio::spawn(Arc::clone(&telemetry).metrics_loop(|| Some(SystemMetrics::default())));
    let first_broadcast = receive_message(&mut receiver).await;
    let first_snapshot: Value = serde_json::from_str(&watchdog(snapshot).await).unwrap();
    assert_eq!(first_snapshot, first_broadcast);
    assert_eq!(first_snapshot["type"], "METRICS_UPDATE");
    assert_eq!(
        first_snapshot["data"]["system"],
        json!(SystemMetrics::default())
    );
    assert!(first_snapshot["data"]["services"].is_null());

    metrics_loop.abort();
    let _ = metrics_loop.await;
    let mut receiver = telemetry.broadcast.subscribe();
    watchdog(telemetry.collect_metrics(|| Some(metrics(42.0)))).await;
    let next_broadcast = receive_message(&mut receiver).await;
    assert_eq!(next_broadcast["data"]["system"]["cpu_usage"], 42.0);
    assert!(next_broadcast["data"]["services"].is_null());

    release_sender.send(()).expect("scan still waiting");
    watchdog(refresh).await.expect("scan task completed");
    assert!(telemetry
        .try_start_service_refresh(|| panic!("fresh cache was rescanned"))
        .is_none());
    watchdog(telemetry.collect_metrics(|| Some(metrics(43.0)))).await;
    let updated_broadcast = receive_message(&mut receiver).await;
    assert_eq!(updated_broadcast["data"]["system"]["cpu_usage"], 43.0);
    assert_eq!(updated_broadcast["data"]["services"], expected_services);
    let snapshot: Value =
        serde_json::from_str(&watchdog(telemetry.initial_snapshot()).await).unwrap();
    assert_eq!(snapshot["data"]["services"], expected_services);
}
