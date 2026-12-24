use super::*;
use crate::tabs::typed_feedback::is_decode_error;
use serde_json::json;

fn inventory(body: Value) -> Vec<PipelineService> {
    services(&serde_json::from_value(body).unwrap())
}

#[test]
fn application_launch_links_use_the_route_the_server_resolved() {
    let launch = |url: &str, scope: &str| {
        let service = inventory(json!({
            "Sonarr": { "id": "sonarr", "launch_url": url, "launch_scope": scope }
        }));
        // A local server's links depend on the browser's own address.
        service[0].launch_url(&Value::Null, true)
    };
    let url = "https://sonarr.example.com/sonarr";
    assert_eq!(launch(url, "public").as_deref(), Some(url));
    assert_eq!(launch(url, "unavailable"), None);
    for url in [
        "javascript:alert(1)",
        "//evil.example.com",
        "https://user:secret@example.com",
        "/\\evil.example.com",
        "file:///etc/passwd",
    ] {
        assert_eq!(launch(url, "public"), None, "{url}");
    }
    assert_eq!(bytes(1024.0), "1.0 KiB");
    assert_eq!(bytes(f64::NAN), "0 B");
}

#[test]
fn stages_show_installed_apps_and_what_is_wrong_with_them() {
    let rows = inventory(json!({
        "Lidarr": { "id": "lidarr", "status": "not_installed" },
        "Radarr": { "id": "radarr", "status": "stopped" },
        "Sonarr": { "status": "running" },
        "qBittorrent": { "id": "qbittorrent", "status": "running" },
        "Bazarr": { "id": "bazarr", "status": "running", "last_job": {
            "job_id": "1", "action": "update", "status": "failed", "error": "x", "completed_at": "",
        }},
        "Prowlarr": { "id": "prowlarr", "status": "activating" },
    }));
    let blueprints = serde_json::from_value::<BlueprintList>(json!({
        "blueprints": [{ "app_name": "sonarr", "active_port": 8989 }]
    }))
    .unwrap()
    .blueprints;
    let shown = stage_services(&rows, AUTOMATION_APP_IDS, &blueprints)
        .into_iter()
        .map(|app| {
            let issue = app.issue.unwrap_or_default();
            (app.service.name, app.running, app.has_blueprint, issue)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        shown,
        [
            ("Bazarr".into(), true, false, "Needs attention".into()),
            ("Prowlarr".into(), false, false, "activating".into()),
            ("Radarr".into(), false, false, "Stopped".into()),
            ("Sonarr".into(), true, true, String::new()),
        ]
    );
    assert_eq!(pipeline_service_counts(&rows, AUTOMATION_APP_IDS), (2, 4));
    assert_eq!(pipeline_service_counts(&rows, DOWNLOAD_CLIENT_IDS), (1, 1));
}

#[test]
fn a_sync_reply_says_what_changed_even_when_it_failed() {
    let result = json!({ "app_name": "sonarr", "config_applied": true, "ingress_synced": false });
    let done = json!({ "message": "Blueprint synchronized successfully", "result": result });
    match read_sync_reply(true, &done.to_string()) {
        SyncReply::Done(receipt) => assert!(receipt.result.config_applied),
        other => panic!("{other:?}"),
    }
    for unreadable in [
        "<p>Proxy page</p>",
        r#"{"result":{"config_applied":"yes"}}"#,
    ] {
        match read_sync_reply(true, unreadable) {
            SyncReply::Unreadable(error) => assert!(is_decode_error(&error)),
            other => panic!("{other:?}"),
        }
    }

    let stopped = json!({
        "code": "BLUEPRINT_SYNC_FAILED", "message": "Ingress failed", "error_id": "e",
        "failed_phase": "ingress", "partial_commit": true, "retryable": true, "result": result,
    });
    match read_sync_reply(false, &stopped.to_string()) {
        SyncReply::Failed { message, progress } => {
            assert_eq!(message.as_deref(), Some("Ingress failed"));
            let progress = progress.unwrap();
            assert!(progress.partial_commit && progress.result.config_applied);
        }
        other => panic!("{other:?}"),
    }
    // Refusals before the first phase carry no progress.
    for (body, text) in [
        (
            r#"{"code":"LIFECYCLE_BUSY","message":"Busy","error_id":"e"}"#,
            Some("Busy"),
        ),
        (
            r#"{"error":"CSRF token mismatch"}"#,
            Some("CSRF token mismatch"),
        ),
        ("<p>Proxy page</p>", None),
    ] {
        assert_eq!(
            read_sync_reply(false, body),
            SyncReply::Failed {
                message: text.map(str::to_owned),
                progress: None
            }
        );
    }
}

fn job(status: &str, original_size: i64, new_size: i64) -> MediaflowQueueItem {
    MediaflowQueueItem {
        id: 7,
        status: status.into(),
        original_size,
        new_size,
        ..Default::default()
    }
}

/// The server never sent the keys the live panel used to read, so it could not appear.
#[test]
fn live_panel_follows_the_events_the_server_sends() {
    let event = |body: Value| serde_json::from_value::<MediaflowProgressEvent>(body).unwrap();
    let running = event(json!({
        "status": "running",
        "file": "/srv/media/a.mkv",
        "progress": 40,
        "message": "Transcoding (40%)",
    }));
    assert!(is_running_mediaflow_event(&running));
    assert!(!is_terminal_mediaflow_event(&running.status));
    for status in ["idle", "completed", "failed", "cancelled", "needs_rescan"] {
        let event = event(json!({ "status": status, "file": "/srv/media/a.mkv" }));
        assert!(!is_running_mediaflow_event(&event), "{status}");
    }
    let scanning = event(json!({ "status": "running", "message": "Scanning" }));
    assert!(!is_running_mediaflow_event(&scanning));
}

#[test]
fn queue_summary_counts_jobs_and_saved_bytes() {
    let summary = QueueSummary::from_jobs(&[
        job("PENDING_APPROVAL", 1000, 0),
        job("PROCESSING", 1000, 0),
        job("COMPLETED", 1000, 400),
        job("COMPLETED", 100, 400),
    ]);
    assert_eq!(
        summary,
        QueueSummary {
            queued: 4,
            pending: 1,
            processing: 1,
            saved_bytes: 600.0,
        }
    );
}

#[test]
fn approvals_send_the_reviewed_source_fingerprint() {
    let mut row = job("PENDING_APPROVAL", 1000, 0);
    assert_eq!(
        decision_endpoint_and_payload("approve", &row),
        ("/api/v1/admin/mediaflow/approve/7".into(), None)
    );
    row.source_fingerprint = "v1:sha256:0123456789abcdef".into();
    assert_eq!(
        decision_endpoint_and_payload("approve", &row),
        (
            "/api/v1/admin/mediaflow/approve/7".into(),
            Some(json!({ "sourceFingerprint": "v1:sha256:0123456789abcdef" }))
        )
    );
    for verb in ["decline", "cancel"] {
        assert_eq!(
            decision_endpoint_and_payload(verb, &row),
            ("/api/v1/admin/mediaflow/decline/7".into(), None)
        );
    }
    assert_eq!(
        short_source_fingerprint(&row.source_fingerprint).as_deref(),
        Some("sha256:0123456789ab")
    );
    assert_eq!(short_source_fingerprint(" "), None);
}
