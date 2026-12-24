use super::*;
use serde_json::{from_value, json, to_value};

#[test]
fn public_entries_send_catalog_metadata_only_and_read_as_apps() {
    let public = PublicMarketplaceApp {
        id: "sonarr".into(),
        name: "Sonarr".into(),
        desc: "TV".into(),
        hits: 3,
        category: "arr".into(),
        status: "not_installed".into(),
        default_port: 8989,
        web_path: "/sonarr".into(),
        update_channels: crate::package_channel_options(&BTreeMap::from([(
            "nightly".into(),
            PackageChannelSpec::default(),
        )])),
        inventory_mode: INVENTORY_MODE_PUBLIC_REDACTED.into(),
        ..Default::default()
    };
    let wire = to_value(&public).unwrap();
    assert_eq!(
        wire,
        json!({
            "id": "sonarr", "name": "Sonarr", "desc": "TV", "hits": 3, "category": "arr",
            "status": "not_installed", "default_port": 8989, "web_path": "/sonarr",
            "update_channels": to_value(&public.update_channels).unwrap(),
            "inventory_known": false, "inventory_authenticated": false,
            "inventory_mode": "public_redacted",
        })
    );
    let app: MarketplaceApp = from_value(wire.clone()).unwrap();
    // Every field the server sends has a reader with the same name.
    let read = to_value(&app).unwrap();
    for (field, sent) in wire.as_object().unwrap() {
        if field != "inventory_authenticated" {
            assert_eq!(&read[field], sent, "{field}");
        }
    }
    assert!(!app.inventory_authenticated);
    assert!(to_value(PublicMarketplaceApp::default())
        .unwrap()
        .get("default_port")
        .is_none());
}

#[test]
fn package_progress_events_keep_their_wire_format() {
    let running = PackageProgressEvent {
        kind: PACKAGE_PROGRESS_EVENT.into(),
        package_id: "sonarr".into(),
        job_id: "job-1".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 40,
        line: "Downloading".into(),
        started_at: "2026-12-01T10:00:00Z".into(),
        ..Default::default()
    };
    let mut before = json!({
        "type": "package:progress", "package_id": "sonarr", "job_id": "job-1",
        "action": "update", "status": "updating", "progress": 40, "line": "Downloading",
        "started_at": "2026-12-01T10:00:00Z",
    });
    assert_eq!(to_value(&running).unwrap(), before);
    before["finished_at"] = json!("2026-12-01T10:01:00Z");
    before["expected_target_version"] = json!("4.1");
    before["achieved_version"] = json!("4.1");
    let finished = PackageProgressEvent {
        finished_at: Some("2026-12-01T10:01:00Z".into()),
        expected_target_version: Some("4.1".into()),
        achieved_version: Some("4.1".into()),
        ..running
    };
    assert_eq!(to_value(&finished).unwrap(), before);
    assert_eq!(
        from_value::<PackageProgressEvent>(before).unwrap(),
        finished
    );
}

#[test]
fn lifecycle_and_channel_answers_keep_their_wire_format() {
    assert_eq!(
        to_value(PackageLifecycleReceipt {
            message: "started".into(),
            package: "sonarr".into(),
            status: "uninstalling".into(),
            action: "uninstall".into(),
            started_at: "2026-12-01T10:00:00Z".into(),
            job_id: "job-1".into(),
            purge: true,
        })
        .unwrap(),
        json!({
            "message": "started", "package": "sonarr", "status": "uninstalling",
            "action": "uninstall", "started_at": "2026-12-01T10:00:00Z", "job_id": "job-1",
            "purge": true,
        })
    );
    // An empty channel list is sent, unlike in the catalog.
    assert_eq!(
        to_value(PackageChannelSelection {
            package: "sonarr".into(),
            selected_channel: "stable".into(),
            installed_channel: String::new(),
            update_channels: Vec::new(),
        })
        .unwrap(),
        json!({
            "package": "sonarr", "selected_channel": "stable", "installed_channel": "",
            "update_channels": [],
        })
    );
    assert_eq!(
        to_value(PackageTargetRequest::default()).unwrap(),
        json!({})
    );
}

#[test]
fn the_update_list_names_a_source_only_where_one_is_known() {
    let bare = PackageUpdate {
        package_id: "radarr".into(),
        installed: true,
        ..Default::default()
    };
    let known = PackageUpdate {
        package_id: "sonarr".into(),
        latest_version: "2.0.0".into(),
        update_available: true,
        release_url: "https://example.test/r".into(),
        source_key: "github:sonarr/sonarr".into(),
        update_repo_url: "https://example.test/repo".into(),
        update_source_key: "github:sonarr/sonarr".into(),
        update_url: "https://example.test/r".into(),
        ..Default::default()
    };
    assert_eq!(
        to_value(PackageUpdateList {
            message: "checked".into(),
            updates: vec![bare, known],
            updates_available: 1,
        })
        .unwrap(),
        json!({
            "message": "checked",
            "updates": [
                {
                    "package_id": "radarr", "installed": true, "installed_version": "",
                    "latest_version": "", "update_available": false, "checked_at": "",
                    "release_url": "", "error": "", "source_key": "",
                },
                {
                    "package_id": "sonarr", "installed": false, "installed_version": "",
                    "latest_version": "2.0.0", "update_available": true, "checked_at": "",
                    "release_url": "https://example.test/r", "error": "",
                    "source_key": "github:sonarr/sonarr",
                    "update_repo_url": "https://example.test/repo",
                    "update_source_key": "github:sonarr/sonarr",
                    "update_url": "https://example.test/r",
                },
            ],
            "updates_available": 1,
        })
    );
}

#[test]
fn an_update_entry_reads_both_names_of_the_release_page() {
    // The list repeats the release page as `update_url`, so neither name may be
    // an alias of the other.
    let update: PackageUpdate = from_value(json!({
        "package_id": "sonarr", "release_url": "https://example.test/r",
        "update_url": "https://example.test/r",
    }))
    .unwrap();
    assert_eq!(update.release_url, update.update_url);
}
