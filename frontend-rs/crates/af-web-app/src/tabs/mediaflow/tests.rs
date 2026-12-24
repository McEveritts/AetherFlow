use super::*;

#[test]
fn application_launch_links_allow_web_routes_and_reject_credential_urls() {
    assert_eq!(
        safe_launch_url(&json!({"web_ui_url":"/apps/sonarr"})),
        Some("/apps/sonarr".into())
    );
    assert_eq!(
        safe_launch_url(&json!({"url":"https://media.example.com"})),
        Some("https://media.example.com".into())
    );
    for url in [
        "javascript:alert(1)",
        "//evil.example.com",
        "https://user:secret@example.com",
        "/\\evil.example.com",
        "file:///etc/passwd",
    ] {
        assert_eq!(safe_launch_url(&json!({"url":url})), None, "{url}");
    }
    assert_eq!(bytes(1024.0), "1.0 KiB");
    assert_eq!(bytes(f64::NAN), "0 B");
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
