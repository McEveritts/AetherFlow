use super::*;
use crate::peers::scopes::{access_allows, canonicalize, classify, RouteDecision};
use crate::ws::telemetry_tests::{
    broadcast_metrics, readable_by_account, readable_by_peer, subscribe_to_live_events,
};
use af_db::peers::{AccessLevel, AccessMap};
use af_models::api_notifications::{CreateNotificationRuleRequest, PendingActionsPage};
use af_models::live_events::LiveEvent;
use tokio::sync::broadcast::Receiver;

/// The next event as it is sent, and as the dashboard reads it.
fn next_event(events: &mut Receiver<String>) -> (String, LiveEvent) {
    let message = events.try_recv().expect("the server sent an event");
    let event = serde_json::from_str(&message).unwrap();
    (message, event)
}

/// The API route that shows the same thing as a broadcast event.
///
/// This match has no wildcard on purpose: a new event does not compile here until it has
/// a route, and the test below then fails until the server really sends it.
fn same_data_in_the_api(event: &LiveEvent) -> &'static str {
    match event {
        LiveEvent::Metrics { .. } => "/api/v1/auth/system/metrics",
        LiveEvent::Notification { .. } => "/api/v1/auth/notifications",
        LiveEvent::PackageProgress(_) => "/api/v1/auth/packages/sonarr/progress",
        LiveEvent::PendingActions { .. } => "/api/v1/admin/actions/pending",
        LiveEvent::LogEntry { .. } => panic!("log lines have their own socket"),
        LiveEvent::Unknown => panic!("the server sent an event that is not in the list"),
    }
}

fn start_package_job() {
    assert!(af_services::try_start_package_job(
        af_services::PackageJobInfo {
            job_id: "job-1".into(),
            package_id: "sonarr".into(),
            action: "update".into(),
            status: "updating".into(),
            progress: 1,
            last_line: String::new(),
            started_at: "2026-12-01T10:00:00Z".into(),
            expected_target_version: None,
        }
    ));
    emit_package_progress(
        "sonarr",
        "update",
        "updating",
        40,
        "Downloading",
        "2026-12-01T10:00:00Z",
        "job-1",
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_server_sends_every_live_event_to_those_who_can_read_it_in_the_api() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let (root, connection) = lifecycle_status_fixture();
    af_db::init_db().unwrap();
    af_db::observe_pending_actions(crate::ws::broadcast_pending_actions);
    let mut events = subscribe_to_live_events();

    // Each of these is the code that sends the event in production.
    let rule =
        crate::notifications_ext::create_notification_rule(Json(CreateNotificationRuleRequest {
            name: "Memory".into(),
            condition_type: "memory_usage".into(),
            condition_value: "0".into(),
            level: "warning".into(),
        }))
        .await;
    assert_eq!(rule.status(), StatusCode::CREATED);
    // On a busy machine the first checks may have no reading yet.
    for _ in 0..60 {
        crate::notifications_ext::evaluate_active_rules_once().await;
        if !events.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    broadcast_metrics(12.5).await;
    start_package_job();
    af_db::queue_action("destructive", "assistant", "restart:sonarr", "Fixture")
        .queued_action_id()
        .unwrap();

    let mut sent = std::collections::BTreeSet::new();
    while !events.is_empty() {
        let (message, event) = next_event(&mut events);
        let path = same_data_in_the_api(&event);
        sent.insert(path);

        assert!(readable_by_account(&message, true).is_some(), "{message}");
        assert_eq!(
            readable_by_account(&message, false).is_some(),
            !path.starts_with("/api/v1/admin/"),
            "{message}"
        );

        let RouteDecision::Allowed(requirement) =
            classify(&axum::http::Method::GET, &canonicalize(path).unwrap())
        else {
            panic!("a paired server cannot read {path}");
        };
        let read = AccessLevel::Read;
        for access in [
            AccessMap::none(),
            AccessMap {
                services: read,
                ..AccessMap::none()
            },
            AccessMap {
                marketplace: read,
                ..AccessMap::none()
            },
            AccessMap {
                settings: read,
                ..AccessMap::none()
            },
        ] {
            assert_eq!(
                readable_by_peer(&message, &access).is_some(),
                access_allows(&access, requirement),
                "{access:?} {message}"
            );
        }
    }
    assert_eq!(
        sent.into_iter().collect::<Vec<_>>(),
        [
            "/api/v1/admin/actions/pending",
            "/api/v1/auth/notifications",
            "/api/v1/auth/packages/sonarr/progress",
            "/api/v1/auth/system/metrics",
        ]
    );
    drop(connection);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn every_change_to_the_approvals_sends_the_total_that_the_api_reports() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    crate::plugins::tests::ensure_shared_test_db();
    af_db::observe_pending_actions(crate::ws::broadcast_pending_actions);
    let mut events = subscribe_to_live_events();

    async fn total_in_the_api() -> u64 {
        let response = list_pending_actions(None, Query(HashMap::new())).await;
        let body = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        serde_json::from_slice::<PendingActionsPage>(&body)
            .unwrap()
            .total
            .unwrap()
    }
    async fn assert_sent(events: &mut Receiver<String>, expected: u64) {
        let (_, event) = next_event(events);
        let LiveEvent::PendingActions { data } = event else {
            panic!("unexpected event {event:?}");
        };
        assert_eq!(data.total, expected);
        assert_eq!(total_in_the_api().await, expected);
        assert!(events.is_empty());
    }

    let before = total_in_the_api().await;
    let queue = |action: &str| {
        af_db::queue_action_if_not_pending("destructive", "auto-healing", action, "Fixture")
            .queued_action_id()
    };
    let first = queue("restart:sonarr").unwrap();
    assert_sent(&mut events, before + 1).await;
    let second = queue("restart:radarr").unwrap();
    assert_sent(&mut events, before + 2).await;
    // The same action again changes nothing, so it sends nothing.
    assert_eq!(queue("restart:radarr"), None);
    assert!(events.is_empty());

    let admin = progress_test_user("admin", None);
    let rejected = reject_action(Path(first), Extension(admin), HeaderMap::new()).await;
    assert_eq!(rejected.status(), StatusCode::OK);
    assert_sent(&mut events, before + 1).await;
    af_db::resolve_action(second, "approved", "admin").unwrap();
    assert_sent(&mut events, before).await;
}
