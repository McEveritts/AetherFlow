//! The JSON literals here are what the server sent before these types moved out of
//! `af-api`. Changing one changes the API for every other release.

use super::*;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::fmt::Debug;

/// `value` must serialize to exactly `wire`, and `wire` must read back as `value`.
#[track_caller]
fn assert_wire<T>(value: T, wire: Value)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    assert_eq!(serde_json::to_value(&value).unwrap(), wire);
    assert_eq!(serde_json::from_value::<T>(wire).unwrap(), value);
}

fn read<T: DeserializeOwned>(wire: Value) -> T {
    serde_json::from_value(wire).unwrap()
}

fn entry(name: &str, kind: &str) -> Entry {
    Entry {
        name: name.to_string(),
        path: format!("media/{name}"),
        kind: kind.to_string(),
        size: 42,
        modified: Some("2026-12-01T10:00:00+00:00".to_string()),
    }
}

fn entry_json(name: &str, kind: &str) -> Value {
    json!({
        "name": name, "path": format!("media/{name}"), "kind": kind, "size": 42,
        "modified": "2026-12-01T10:00:00+00:00",
    })
}

#[test]
fn listings_keep_their_wire_format() {
    let mut link = entry_json("latest", "symlink");
    link["target_kind"] = json!("directory");
    assert_wire(
        EntriesResponse {
            path: "media".to_string(),
            entries: vec![
                entry("a.mkv", "file").into(),
                BrowserEntry {
                    entry: entry("latest", "symlink"),
                    target_kind: Some("directory".to_string()),
                },
            ]
            .into(),
            max_upload_bytes: 1024,
        },
        json!({
            "path": "media", "entries": [entry_json("a.mkv", "file"), link],
            "max_upload_bytes": 1024,
        }),
    );
    assert_wire(
        SearchResponse {
            entries: vec![Entry {
                modified: None,
                ..entry("a.mkv", "file")
            }]
            .into(),
            truncated: true,
            ai_interpretation: None,
            ai_powered: None,
        },
        json!({
            "entries": [{
                "name": "a.mkv", "path": "media/a.mkv", "kind": "file", "size": 42,
                "modified": null,
            }],
            "truncated": true,
        }),
    );
    assert_wire(
        SearchResponse {
            ai_interpretation: Some("Videos".to_string()),
            ai_powered: Some(true),
            ..Default::default()
        },
        json!({
            "entries": [], "truncated": false,
            "ai_interpretation": "Videos", "ai_powered": true,
        }),
    );
    assert_wire(
        InfoResponse {
            entry: entry("a.mkv", "file"),
            checksums: BTreeMap::from([("md5".to_string(), "00".to_string())]),
            num_files: None,
            num_dirs: None,
        },
        json!({"entry": entry_json("a.mkv", "file"), "checksums": {"md5": "00"}}),
    );
    assert_wire(
        InfoResponse {
            entry: entry("shows", "directory"),
            num_files: Some(3),
            num_dirs: Some(1),
            ..Default::default()
        },
        json!({
            "entry": entry_json("shows", "directory"), "checksums": {},
            "num_files": 3, "num_dirs": 1,
        }),
    );
}

#[test]
fn one_bad_entry_does_not_hide_the_others() {
    let listing: EntriesResponse = read(json!({
        "path": "",
        "entries": [
            entry_json("a.mkv", "file"),
            {"name": "no path"},
            "not an entry",
            {"name": "bare", "path": "bare", "from_a_newer_release": {"x": 1}},
        ],
        "also_new": true,
    }));
    let names: Vec<_> = listing.entries.iter().map(|row| &row.entry.name).collect();
    assert_eq!(names, ["a.mkv", "bare"]);
    assert_eq!(listing.entries.unreadable(), 2);

    // A missing or renamed list is an error. It must not look like an empty folder.
    assert!(serde_json::from_value::<EntriesResponse>(json!({"path": ""})).is_err());
    assert!(serde_json::from_value::<EntriesResponse>(json!({"path": "", "entries": {}})).is_err());
    let null: EntriesResponse = read(json!({"path": "", "entries": null}));
    assert!(null.entries.is_empty());
}

#[test]
fn a_link_opens_as_its_target() {
    let mut link = BrowserEntry::from(entry("latest", "symlink"));
    assert_eq!(link.opens_as(), "symlink");
    link.target_kind = Some("directory".to_string());
    assert_eq!(link.opens_as(), "directory");
}

#[test]
fn editor_and_mutation_bodies_keep_their_wire_format() {
    assert_wire(
        PreviewResponse {
            path: "a.txt".to_string(),
            content: "hi".to_string(),
            truncated: false,
        },
        json!({"path": "a.txt", "content": "hi", "truncated": false}),
    );
    assert_wire(
        ContentResponse {
            path: "a.txt".to_string(),
            content: "hi".to_string(),
            etag: "e1".to_string(),
        },
        json!({"path": "a.txt", "content": "hi", "etag": "e1"}),
    );
    assert!(serde_json::from_value::<ContentResponse>(json!({"path": "a.txt"})).is_err());
    assert_wire(
        PutContentRequest {
            content: "hi".to_string(),
            etag: "e1".to_string(),
        },
        json!({"content": "hi", "etag": "e1"}),
    );
    assert_wire(
        PutContentResponse {
            success: true,
            etag: "e2".to_string(),
            accounting_pending: false,
        },
        json!({"success": true, "etag": "e2", "accounting_pending": false}),
    );
    assert_wire(
        CreateDirectoryRequest {
            path: "new".to_string(),
            parents: false,
        },
        json!({"path": "new"}),
    );
    assert_wire(
        CreateFileRequest {
            path: "new.txt".to_string(),
            content: Some(String::new()),
        },
        json!({"path": "new.txt", "content": ""}),
    );
    assert_wire(
        DeleteRecursiveRequest {
            path: "old".to_string(),
        },
        json!({"path": "old"}),
    );
    assert_wire(
        MutationSuccessResponse { success: true },
        json!({"success": true}),
    );
    assert_wire(
        DeleteSuccessResponse {
            success: true,
            accounting_pending: true,
        },
        json!({"success": true, "accounting_pending": true}),
    );
}

#[test]
fn copy_and_move_requests_accept_every_spelling_they_did() {
    let request = CopyMoveRequest {
        from: "a".to_string(),
        to: "b".to_string(),
        conflict: Some(OperationConflictPolicy::KeepBoth),
        ..Default::default()
    };
    assert_wire(
        request.clone(),
        json!({"from": "a", "to": "b", "conflict": "keep-both"}),
    );
    for (key, value) in [
        ("policy", "rename"),
        ("on_conflict", "keep_both"),
        ("onConflict", " KeepBoth "),
    ] {
        assert_eq!(
            read::<CopyMoveRequest>(json!({"from": "a", "to": "b", key: value})),
            request
        );
    }
    for key in ["override", "overwrite", "replace"] {
        let parsed: CopyMoveRequest = read(json!({"from": "a", "to": "b", key: true}));
        assert_eq!(parsed.overwrite_existing, Some(true));
    }
    for key in ["rename", "keep_both", "keepBoth"] {
        let parsed: CopyMoveRequest = read(json!({"from": "a", "to": "b", key: true}));
        assert_eq!(parsed.rename, Some(true));
    }
    let refused = serde_json::from_value::<CopyMoveRequest>(
        json!({"from": "a", "to": "b", "conflict": "ask"}),
    )
    .unwrap_err();
    assert_eq!(refused.to_string(), OperationConflictPolicy::EXPECTED);

    assert_wire(
        CopyMoveResponse {
            success: true,
            path: "b".to_string(),
            from: "a".to_string(),
            to: "b".to_string(),
            accounting_pending: false,
        },
        json!({
            "success": true, "path": "b", "from": "a", "to": "b", "accounting_pending": false,
        }),
    );
}

#[test]
fn archive_and_upload_bodies_keep_their_wire_format() {
    assert_wire(
        ArchiveRequest {
            paths: vec!["a".to_string()],
            format: "zip".to_string(),
        },
        json!({"paths": ["a"], "format": "zip"}),
    );
    let ticket = ArchiveTicketResponse {
        url: "/download?ticket=hush".to_string(),
        filename: "a.zip".to_string(),
    };
    assert!(!format!("{ticket:?}").contains("hush"));
    assert_wire(
        ticket,
        json!({"url": "/download?ticket=hush", "filename": "a.zip"}),
    );

    let uploads = json!({"uploads": [{
        "id": "u1", "path": "a.mkv", "length": 10, "offset": 4,
        "status": "active", "fingerprint": "f",
    }]});
    assert_wire(
        DiscoverUploadsResponse {
            uploads: vec![UploadSessionSummary {
                id: "u1".to_string(),
                path: "a.mkv".to_string(),
                length: 10,
                offset: 4,
                status: "active".to_string(),
                fingerprint: "f".to_string(),
            }]
            .into(),
        },
        uploads,
    );
    // Resuming at a guessed offset would corrupt the file.
    let without_offset: DiscoverUploadsResponse = read(json!({"uploads": [
        {"id": "u1", "path": "a.mkv", "length": 10, "fingerprint": "f"},
    ]}));
    assert_eq!(without_offset.uploads.unreadable(), 1);
}

#[test]
fn policy_keeps_its_wire_format_and_settings_it_does_not_know() {
    let wire = json!({
        "permissions": {
            "read": true, "create": true, "rename": true, "modify": true,
            "delete": false, "share": true, "download": true, "execute": false,
        },
        "rules": [
            {"path": "private", "allow": false, "regex": false},
            {"path": "/x", "allow": true, "regex": true, "regexp": {"raw": "^/x"}},
        ],
        "scope": "users/7",
    });
    let policy = PolicyDocument {
        permissions: PolicyPermissions {
            delete: Some(false),
            ..PolicyPermissions::standard()
        },
        rules: vec![
            PathRule {
                path: "private".to_string(),
                ..Default::default()
            },
            PathRule {
                path: "/x".to_string(),
                allow: true,
                regex: true,
                regexp: Some(RuleExpression {
                    raw: "^/x".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
        scope: "users/7".to_string(),
        ..Default::default()
    };
    assert!(!policy.has_unknown_fields());
    assert!(policy.permissions.is_complete());
    assert_wire(policy, wire.clone());

    for pointer in ["", "/permissions", "/rules/0", "/rules/1/regexp"] {
        let mut newer = wire.clone();
        newer.pointer_mut(pointer).unwrap()["added_later"] = json!([1]);
        let policy: PolicyDocument = read(newer.clone());
        assert!(policy.has_unknown_fields(), "{pointer}");
        assert_eq!(serde_json::to_value(policy).unwrap(), newer, "{pointer}");
    }

    // An older server that never heard of a permission did not deny it.
    let mut older = wire.clone();
    older["permissions"]
        .as_object_mut()
        .unwrap()
        .remove("execute");
    let older: PolicyDocument = read(older);
    assert_eq!(older.permissions.execute, None);
    assert!(!older.permissions.is_complete());

    let mut broken_rule = wire;
    broken_rule["rules"][0] = json!({"path": "private"});
    assert!(serde_json::from_value::<PolicyDocument>(broken_rule).is_err());
}

#[test]
fn preferences_and_usage_keep_their_wire_format() {
    let wire = json!({
        "view": "gallery", "sort": "modified", "direction": "desc",
        "show_hidden": true, "single_click": true, "natural_sort": false,
        "redirect_after_copy_move": true, "date_format": true,
        "editor_theme": "monokai", "locale": "de",
    });
    let preferences = PreferencesDocument {
        view: ViewMode::Gallery,
        sort: SortField::Modified,
        direction: SortDirection::Desc,
        show_hidden: true,
        single_click: true,
        natural_sort: false,
        redirect_after_copy_move: true,
        date_format: true,
        editor_theme: "monokai".to_string(),
        locale: "de".to_string(),
        ..Default::default()
    };
    assert_wire(preferences, wire.clone());

    let mut newer = wire;
    newer["view"] = json!("timeline");
    newer["added_later"] = json!(true);
    let preferences: PreferencesDocument = read(newer.clone());
    assert_eq!(preferences.view, ViewMode::Other("timeline".to_string()));
    assert_eq!(serde_json::to_value(preferences).unwrap(), newer);

    let older: PreferencesDocument = read(json!({"view": "mosaic", "aceEditorTheme": "github"}));
    assert_eq!(older.view, ViewMode::Grid);
    assert_eq!(older.editor_theme, "github");
    assert!(older.natural_sort);

    assert_wire(
        UsageResponse {
            used_bytes: 5,
            quota_bytes: 10,
            status: "active".to_string(),
        },
        json!({"used_bytes": 5, "quota_bytes": 10, "status": "active"}),
    );
    assert!(serde_json::from_value::<UsageResponse>(json!({"quota_bytes": 10})).is_err());
}

fn event() -> McBrowserAuditEvent {
    McBrowserAuditEvent {
        event_id: "e1".to_string(),
        timestamp: "2026-12-01T10:00:00+00:00".to_string(),
        user_id: 7,
        username: "ada".to_string(),
        trigger: McBrowserEventTrigger::EntryDeleted,
        relative_path: "a.mkv".to_string(),
        destination_path: None,
        byte_delta: -42,
    }
}

fn event_json() -> Value {
    json!({
        "event_id": "e1", "timestamp": "2026-12-01T10:00:00+00:00", "user_id": 7,
        "username": "ada", "trigger": "entry_deleted", "relative_path": "a.mkv",
        "destination_path": null, "byte_delta": -42,
    })
}

#[test]
fn audit_and_queue_keep_their_wire_format() {
    let mut record = event_json();
    record["status"] = json!("completed");
    record["updated_at"] = json!("2026-12-01T10:00:01+00:00");
    let mut failed = record.clone();
    failed["status"] = json!("failed");
    failed["error_code"] = json!("QUOTA");
    let completed = McBrowserAuditRecord {
        event: event(),
        status: AuditEventStatus::Completed,
        error_code: None,
        updated_at: "2026-12-01T10:00:01+00:00".to_string(),
    };
    assert_wire(
        AuditEventsListResponse {
            events: vec![
                completed.clone(),
                McBrowserAuditRecord {
                    status: AuditEventStatus::Failed,
                    error_code: Some("QUOTA".to_string()),
                    ..completed
                },
            ]
            .into(),
            truncated: false,
        },
        json!({"events": [record, failed], "truncated": false}),
    );

    let task = McBrowserQueuedEventTask {
        queue_id: 3,
        event_id: "e1".to_string(),
        status: EventQueueStatus::Queued,
        event: event(),
        enqueued_at: "2026-12-01T10:00:02+00:00".to_string(),
        acknowledged_at: None,
    };
    let task_json = json!({
        "queue_id": 3, "event_id": "e1", "status": "queued", "event": event_json(),
        "enqueued_at": "2026-12-01T10:00:02+00:00",
    });
    assert_wire(
        EventQueueListResponse {
            enabled: true,
            queue_enabled: true,
            tasks: vec![task.clone()].into(),
            truncated: true,
        },
        json!({"enabled": true, "queue_enabled": true, "tasks": [task_json], "truncated": true}),
    );
    let mut acknowledged = task_json;
    acknowledged["status"] = json!("acknowledged");
    acknowledged["acknowledged_at"] = json!("2026-12-01T10:00:03+00:00");
    assert_wire(
        AcknowledgeQueueTaskResponse {
            success: true,
            task: McBrowserQueuedEventTask {
                status: EventQueueStatus::Acknowledged,
                acknowledged_at: Some("2026-12-01T10:00:03+00:00".to_string()),
                ..task
            },
        },
        json!({"success": true, "task": acknowledged}),
    );
}

#[test]
fn an_event_this_build_does_not_know_stays_readable() {
    let mut newer = event_json();
    newer["trigger"] = json!("entry_archived");
    let event: McBrowserAuditEvent = read(newer.clone());
    assert_eq!(event.trigger.as_str(), "entry_archived");
    assert_eq!(serde_json::to_value(event).unwrap(), newer);
}

#[test]
fn event_settings_are_sent_under_both_names() {
    assert_wire(
        EventSettingsDocument {
            enabled: true,
            ..Default::default()
        },
        json!({"enabled": true, "queue_enabled": true}),
    );
    assert!(read::<EventSettingsDocument>(json!({"queue_enabled": true})).enabled);
    assert!(
        !read::<EventSettingsDocument>(json!({"enabled": false, "queue_enabled": true})).enabled
    );
    assert!(serde_json::from_value::<EventSettingsDocument>(json!({})).is_err());
}

#[test]
fn media_previews_keep_their_wire_format() {
    let track = SubtitleTrackInfo {
        path: "a.en.srt".to_string(),
        name: "a.en.srt".to_string(),
        label: "English".to_string(),
        language: None,
        format: "srt".to_string(),
        url: "/subtitle?path=a.en.srt".to_string(),
    };
    let track_json = json!({
        "path": "a.en.srt", "name": "a.en.srt", "label": "English", "language": null,
        "format": "srt", "url": "/subtitle?path=a.en.srt",
    });
    assert_wire(
        SubtitlesDiscoveryResponse {
            path: "a.mkv".to_string(),
            subtitles: vec![track.clone()].into(),
        },
        json!({"path": "a.mkv", "subtitles": [track_json]}),
    );
    let media = MediaMetadataResponse {
        path: "a.png".to_string(),
        name: "a.png".to_string(),
        kind: "file".to_string(),
        content_type: Some("image/png".to_string()),
        size: 9,
        modified: None,
        resolution: Some(ImageResolution {
            width: 4,
            height: 3,
        }),
        subtitles: vec![track].into(),
    };
    let mut media_json = json!({
        "path": "a.png", "name": "a.png", "kind": "file", "content_type": "image/png",
        "size": 9, "modified": null, "resolution": {"width": 4, "height": 3},
        "subtitles": [track_json],
    });
    assert_wire(media.clone(), media_json.clone());
    media_json["action"] = json!("inspect_media_metadata");
    media_json["success"] = json!(true);
    assert_wire(
        ActionResponse::InspectMediaMetadata {
            success: true,
            result: media,
        },
        media_json,
    );
    assert_wire(
        EpubBookPreview {
            path: "b.epub".to_string(),
            title: "B".to_string(),
            author: Some("Ada".to_string()),
            language: None,
            description: None,
            chapters: vec![EpubChapter {
                id: "c1".to_string(),
                title: "One".to_string(),
                href: "c1.xhtml".to_string(),
                paragraphs: vec!["Hi".to_string()],
                text: "Hi".to_string(),
            }]
            .into(),
        },
        json!({
            "path": "b.epub", "title": "B", "author": "Ada", "language": null,
            "description": null,
            "chapters": [{
                "id": "c1", "title": "One", "href": "c1.xhtml", "paragraphs": ["Hi"],
                "text": "Hi",
            }],
        }),
    );
}

#[test]
fn actions_keep_their_wire_format() {
    assert_wire(
        Action::ComputeChecksums {
            path: "a".to_string(),
            algorithms: vec!["sha256".to_string()],
        },
        json!({"action": "compute_checksums", "path": "a", "algorithms": ["sha256"]}),
    );
    assert_wire(
        Action::ExtractArchive {
            archive_path: "a.zip".to_string(),
            destination_dir: "out".to_string(),
        },
        json!({"action": "extract_archive", "archive_path": "a.zip", "destination_dir": "out"}),
    );
    assert_wire(
        Action::CreateArchive {
            source_paths: vec!["a".to_string()],
            destination_path: "a.zip".to_string(),
            format: "zip".to_string(),
        },
        json!({
            "action": "create_archive", "source_paths": ["a"], "destination_path": "a.zip",
            "format": "zip",
        }),
    );
    assert_wire(
        ActionResponse::ComputeChecksums {
            success: true,
            result: ComputeChecksumsActionResult {
                path: "a".to_string(),
                size: 1,
                checksums: BTreeMap::from([("md5".to_string(), "00".to_string())]),
            },
        },
        json!({
            "action": "compute_checksums", "success": true, "path": "a", "size": 1,
            "checksums": {"md5": "00"},
        }),
    );
    assert_wire(
        ActionResponse::ExtractArchive {
            success: true,
            result: ExtractArchiveActionResult {
                archive_path: "a.zip".to_string(),
                destination_dir: "out".to_string(),
                format: "zip".to_string(),
                extracted_files: 2,
                extracted_directories: 1,
                extracted_bytes: 30,
            },
        },
        json!({
            "action": "extract_archive", "success": true, "archive_path": "a.zip",
            "destination_dir": "out", "format": "zip", "extracted_files": 2,
            "extracted_directories": 1, "extracted_bytes": 30,
        }),
    );
    assert_wire(
        ActionResponse::CreateArchive {
            success: true,
            result: CreateArchiveActionResult {
                destination_path: "a.zip".to_string(),
                format: "zip".to_string(),
                entry_count: 2,
                archive_bytes: 30,
            },
        },
        json!({
            "action": "create_archive", "success": true, "destination_path": "a.zip",
            "format": "zip", "entry_count": 2, "archive_bytes": 30,
        }),
    );
}

#[test]
fn shared_folder_and_host_picker_keep_their_wire_format() {
    // `modTime` is null when the file system reports no time. The dashboard used to
    // refuse the whole listing in that case.
    assert_wire(
        RowList::from(vec![SharedFileEntry {
            name: "a.mkv".to_string(),
            size: 42,
            mod_time: None,
            extension: ".mkv".to_string(),
            is_dir: false,
        }]),
        json!([{
            "name": "a.mkv", "size": 42, "modTime": null, "extension": ".mkv", "isDir": false,
        }]),
    );
    assert_wire(
        SharedFileUploadResponse {
            message: "Chunk received".to_string(),
            filename: "a.mkv".to_string(),
            complete: false,
        },
        json!({"message": "Chunk received", "filename": "a.mkv", "complete": false}),
    );
    assert_wire(
        SharedFileDeleteResponse {
            message: "File deleted".to_string(),
            filename: "a.mkv".to_string(),
        },
        json!({"message": "File deleted", "filename": "a.mkv"}),
    );
    assert_wire(
        HostDirectoryListing {
            current_path: "/srv/media".to_string(),
            parent_path: String::new(),
            directories: vec!["shows".to_string()],
            entries: vec![HostDirectoryEntry {
                name: "shows".to_string(),
                path: "/srv/media/shows".to_string(),
                is_dir: true,
                size: 4096,
                mod_time: "2026-12-01T10:00:00+00:00".to_string(),
            }]
            .into(),
        },
        json!({
            "current_path": "/srv/media", "parent_path": "", "directories": ["shows"],
            "entries": [{
                "name": "shows", "path": "/srv/media/shows", "is_dir": true, "size": 4096,
                "mod_time": "2026-12-01T10:00:00+00:00",
            }],
        }),
    );
}
