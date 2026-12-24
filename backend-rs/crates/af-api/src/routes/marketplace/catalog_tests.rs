//! The catalog answers used to be assembled key by key. Each `json!` below is what
//! that code sent for the same input.
use super::*;
use serde_json::json;

#[test]
fn public_entries_keep_their_wire_format() {
    let package = af_models::Package {
        name: "sonarr".into(),
        label: "Sonarr".into(),
        description: "TV".into(),
        hits: 3,
        category: "Arr Stack".into(),
        status: "running".into(),
        launch_url: Some("https://private.example.test".into()),
        default_port: 8989,
        web_path: "/sonarr".into(),
        ..Default::default()
    };
    assert_eq!(
        json!(public_marketplace_app(package)),
        json!({
            "id": "sonarr",
            "name": "Sonarr",
            "desc": "TV",
            "hits": 3,
            "category": "Arr Stack",
            "status": "not_installed",
            "default_port": 8989,
            "web_path": "/sonarr",
            "inventory_known": false,
            "inventory_authenticated": false,
            "inventory_mode": "public_redacted"
        })
    );
    let bare = af_models::Package {
        default_port: -1,
        ..Default::default()
    };
    assert_eq!(
        json!(public_marketplace_app(bare)),
        json!({
            "id": "",
            "name": "",
            "desc": "",
            "hits": 0,
            "category": "",
            "status": "not_installed",
            "inventory_known": false,
            "inventory_authenticated": false,
            "inventory_mode": "public_redacted"
        })
    );
}

#[test]
fn package_progress_keeps_the_wire_format_of_each_state() {
    assert_eq!(
        json!(package_progress_payload("sonarr", None, None, true)),
        json!({"package_id": "sonarr", "status": "idle", "progress": 0})
    );

    let job = |target: Option<&str>| af_services::PackageJobInfo {
        job_id: "job-1".into(),
        package_id: "sonarr".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 40,
        last_line: "Downloading".into(),
        started_at: "2026-12-01T00:00:00Z".into(),
        expected_target_version: target.map(str::to_string),
    };
    let mut running = json!({
        "job_id": "job-1",
        "package_id": "sonarr",
        "action": "update",
        "status": "updating",
        "progress": 40,
        "last_line": "Downloading",
        "started_at": "2026-12-01T00:00:00Z"
    });
    assert_eq!(
        json!(package_progress_payload(
            "sonarr",
            Some(job(None)),
            None,
            true
        )),
        running
    );
    running["expected_target_version"] = json!("2.0.0");
    assert_eq!(
        json!(package_progress_payload(
            "sonarr",
            Some(job(Some("2.0.0"))),
            None,
            true
        )),
        running
    );

    let outcome = |status: &str| af_services::PackageJobOutcome {
        job_id: "job-1".into(),
        package_id: "sonarr".into(),
        action: "update".into(),
        status: status.into(),
        message: "Done".into(),
        started_at: "2026-12-01T00:00:00Z".into(),
        finished_at: "2026-12-01T00:01:00Z".into(),
        achieved_version: Some("2.0.0".into()),
        ..Default::default()
    };
    for (status, progress) in [("completed", 100), ("failed", 0), ("interrupted", 0)] {
        assert_eq!(
            json!(package_progress_payload(
                "sonarr",
                None,
                Some(outcome(status)),
                true
            )),
            json!({
                "package_id": "sonarr",
                "job_id": "job-1",
                "action": "update",
                "status": status,
                "progress": progress,
                "last_line": "Done",
                "message": "Done",
                "started_at": "2026-12-01T00:00:00Z",
                "finished_at": "2026-12-01T00:01:00Z",
                "last_job": {
                    "job_id": "job-1",
                    "package_id": "sonarr",
                    "action": "update",
                    "status": status,
                    "message": "Done",
                    "started_at": "2026-12-01T00:00:00Z",
                    "finished_at": "2026-12-01T00:01:00Z",
                    "achieved_version": "2.0.0"
                }
            })
        );
    }
}

#[test]
fn update_records_keep_their_wire_format_and_hide_private_errors() {
    let record = af_services::workers::PackageUpdateRecord {
        package_id: "sonarr".into(),
        installed: true,
        installed_version: "1.0.0".into(),
        latest_version: "2.0.0".into(),
        update_available: true,
        checked_at: "2026-12-01T00:00:00Z".into(),
        release_url: "https://releases.example.test/2.0.0".into(),
        error: "PRIVATE /etc/fixture".into(),
        source_key: "github:sonarr/sonarr".into(),
    };
    let update = package_update(record);
    let before = json!({
        "package_id": "sonarr",
        "installed": true,
        "installed_version": "1.0.0",
        "latest_version": "2.0.0",
        "update_available": true,
        "checked_at": "2026-12-01T00:00:00Z",
        "release_url": "https://releases.example.test/2.0.0",
        "error": "Update status could not be confirmed",
        "source_key": "github:sonarr/sonarr"
    });
    assert_eq!(json!(update), before);
    assert_eq!(
        json!(PackageUpdateCheck {
            message: UPDATE_CHECK_COMPLETED.into(),
            package: "sonarr".into(),
            update: Some(update),
            ..Default::default()
        }),
        json!({
            "message": "Package update check completed",
            "package": "sonarr",
            "update_available": false,
            "installed_version": null,
            "latest_version": null,
            "update_url": null,
            "release_url": null,
            "update_repo_url": null,
            "update_source_key": null,
            "checked_at": null,
            "last_error": null,
            "error": null,
            "update": before
        })
    );
}
