use super::telemetry::{Broadcast, SentServices, ServiceCache, ServicesView, TELEMETRY};
use super::Telemetry;
use af_models::api_services::{
    ServiceComponentStatus, ServiceInventory, ServiceStatusItem, ServicesUpdate, TelemetryUpdate,
};
use af_models::live_events::LiveEvent;
use af_models::{PackageJobOutcomeRecord, SystemMetrics};
use serde_json::{json, Value};
use std::future::Future;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, oneshot};

/// Everything the server broadcasts from now on, before it is reduced for each viewer.
pub(crate) struct LiveEvents(broadcast::Receiver<Broadcast>);

impl LiveEvents {
    pub(crate) fn subscribe() -> Self {
        Self(TELEMETRY.broadcast.subscribe())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn next_message(&mut self) -> String {
        match self.0.try_recv().expect("the server sent an event") {
            Broadcast::Metrics(metrics) => first_frame(&TELEMETRY, &metrics),
            Broadcast::Event(text) => text,
        }
    }
}

pub(crate) async fn broadcast_metrics(cpu_usage: f64) {
    TELEMETRY
        .collect_metrics(move || Some(metrics(cpu_usage)))
        .await;
}

pub(crate) fn readable_by_account(message: &str, admin: bool) -> Option<String> {
    super::websocket_message_for_session(message.into(), admin)
}

pub(crate) fn readable_by_peer(message: &str, access: &af_db::peers::AccessMap) -> Option<String> {
    super::websocket_message_for_peer_session(message.into(), access)
}

pub(super) fn inventory(item: ServiceStatusItem) -> ServiceInventory {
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

pub(super) fn metrics(cpu_usage: f64) -> SystemMetrics {
    SystemMetrics {
        cpu_usage,
        ..Default::default()
    }
}

/// The first frame for a client that may see everything.
fn first_frame(telemetry: &Telemetry, metrics: &SystemMetrics) -> String {
    telemetry
        .metrics_frame(metrics, ServicesView::Full, &mut SentServices::default())
        .unwrap()
}

/// Every field is set and named here on purpose. A new field does not compile until
/// this test says whether viewers may see it.
pub(super) fn complete_service() -> ServiceStatusItem {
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
    let message = first_frame(&telemetry, &metrics(12.5));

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
    let ServicesUpdate::List(services) = decoded.services else {
        panic!("{:?}", decoded.services);
    };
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
    assert_eq!(peer.services, ServicesUpdate::NotAllowed);
    assert_eq!(peer.system.cpu_usage, 12.5);
}

#[test]
fn each_client_gets_the_services_only_when_they_are_new_to_it() {
    let telemetry = Telemetry::new();
    let system = metrics(12.5);
    let frame = |view, sent: &mut SentServices| -> Value {
        serde_json::from_str(&telemetry.metrics_frame(&system, view, sent).unwrap()).unwrap()
    };
    let store = |services| {
        let mut cache = telemetry.services.lock().unwrap();
        cache.store(services, Instant::now());
    };
    let without = json!({"type": "METRICS_UPDATE", "data": {"system": system}});
    let with = |services: Value| json!({"type": "METRICS_UPDATE", "data": {"system": system, "services": services}});

    // Older dashboards empty their list for null and keep it when the key is missing,
    // so services that were not read yet must not be sent as null.
    let mut full = SentServices::default();
    assert_eq!(frame(ServicesView::Full, &mut full), without);

    let known = inventory(complete_service());
    store(known.clone());
    assert_eq!(frame(ServicesView::Full, &mut full), with(json!(known)));
    store(known.clone());
    assert_eq!(frame(ServicesView::Full, &mut full), without);

    // Another client starts from the beginning, also when it may see nothing yet.
    let mut other = SentServices::default();
    assert_eq!(frame(ServicesView::Nothing, &mut other), with(Value::Null));
    let changed = service("stopped");
    store(changed.clone());
    assert_eq!(frame(ServicesView::Nothing, &mut other), without);
    assert_eq!(
        frame(ServicesView::Public, &mut other),
        with(json!(changed))
    );
    assert_eq!(frame(ServicesView::Public, &mut other), without);
    assert_eq!(frame(ServicesView::Full, &mut other), with(json!(changed)));
    assert_eq!(frame(ServicesView::Nothing, &mut other), with(Value::Null));
    assert_eq!(frame(ServicesView::Full, &mut full), with(json!(changed)));
}

#[test]
fn a_growing_uptime_alone_replaces_the_list_once_a_minute() {
    let list = |uptime: &str, status: &str| {
        inventory(ServiceStatusItem {
            uptime: uptime.into(),
            status: status.into(),
            ..complete_service()
        })
    };
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let mut cache = ServiceCache::default();
    for (seconds, uptime, status, expected) in [
        (0, "1m", "running", "1m"),
        (45, "2m", "running", "1m"),
        (60, "2m", "running", "2m"),
        // Anything else is stored at once, with the uptime it came with.
        (75, "3m", "stopped", "3m"),
        (120, "4m", "stopped", "3m"),
    ] {
        cache.store(list(uptime, status), after(seconds));
        let stored = cache.value.as_deref().unwrap();
        assert_eq!(*stored, list(expected, status), "after {seconds} s");
    }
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
        let frame = first_frame(telemetry, &metrics(12.0));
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
    assert_eq!(services(&telemetry), ServicesUpdate::List(known));
    telemetry.services.lock().unwrap().last_finished = None;
    let recovered = service("stopped");
    let refresh = telemetry
        .try_start_service_refresh({
            let recovered = recovered.clone();
            move || Ok(recovered)
        })
        .unwrap();
    watchdog(refresh).await.unwrap();
    assert_eq!(services(&telemetry), ServicesUpdate::List(recovered));
    let initial = Arc::new(Telemetry::new());
    watchdog(
        initial
            .try_start_service_refresh(|| anyhow::bail!("journal unavailable"))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(services(&initial), ServicesUpdate::Unchanged);
}

async fn watchdog<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("telemetry operation did not make progress")
}

async fn receive_metrics(receiver: &mut broadcast::Receiver<Broadcast>) -> Arc<SystemMetrics> {
    match watchdog(receiver.recv()).await.expect("broadcast closed") {
        Broadcast::Metrics(metrics) => metrics,
        Broadcast::Event(text) => panic!("unexpected event {text}"),
    }
}

#[tokio::test]
async fn a_missing_reading_sends_no_frame_and_keeps_the_last_values() {
    let telemetry = Telemetry::new();
    let mut receiver = telemetry.broadcast.subscribe();
    telemetry.collect_metrics(|| None).await;
    assert!(receiver.is_empty());
    assert!(telemetry.cached_metrics().is_none());

    telemetry.collect_metrics(|| Some(metrics(12.0))).await;
    let sent = receive_metrics(&mut receiver).await;
    telemetry.collect_metrics(|| None).await;
    assert!(receiver.is_empty());
    assert_eq!(telemetry.cached_metrics(), Some(sent));
}

#[test]
fn stalled_services_do_not_block_metrics() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .expect("test runtime");
    runtime.block_on(assert_stalled_services_do_not_block_metrics());
}

async fn assert_stalled_services_do_not_block_metrics() {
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

    let metrics_loop =
        tokio::spawn(Arc::clone(&telemetry).metrics_loop(|| Some(SystemMetrics::default())));
    let broadcast = receive_metrics(&mut receiver).await;
    assert_eq!(*broadcast, SystemMetrics::default());
    assert_eq!(telemetry.cached_metrics(), Some(broadcast));
    metrics_loop.abort();
    let _ = metrics_loop.await;

    release_sender.send(()).expect("scan still waiting");
    watchdog(refresh).await.expect("scan task completed");
    assert!(telemetry
        .try_start_service_refresh(|| panic!("fresh cache was rescanned"))
        .is_none());
    let frame: Value = serde_json::from_str(&first_frame(&telemetry, &metrics(43.0))).unwrap();
    assert_eq!(frame["data"]["services"], expected_services);
}
