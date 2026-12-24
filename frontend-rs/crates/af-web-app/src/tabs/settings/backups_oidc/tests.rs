use super::*;

struct ActiveServerGuard;
impl ActiveServerGuard {
    fn new(server: Option<&str>) -> Self {
        af_web_core::api::set_active_server(server.map(str::to_string));
        Self
    }
}
impl Drop for ActiveServerGuard {
    fn drop(&mut self) {
        af_web_core::api::set_active_server(None);
    }
}

#[test]
fn backup_download_href_routes_direct_anchor_without_pre_rewriting_api_path() {
    let _guard = ActiveServerGuard::new(None);
    let api_path = backup_download_path_encoded("snap%202026.sqlite");
    assert_eq!(api_path, "/api/v1/admin/backup/download/snap%202026.sqlite");
    assert_eq!(
        backup_download_href(&api_path),
        "/api/v1/admin/backup/download/snap%202026.sqlite"
    );

    af_web_core::api::set_active_server(Some("media-2".into()));
    assert_eq!(api_path, "/api/v1/admin/backup/download/snap%202026.sqlite");
    let peer_href = backup_download_href(&api_path);
    assert_eq!(
        peer_href,
        "/api/v1/peers/media-2/admin/backup/download/snap%202026.sqlite"
    );
    assert_eq!(backup_download_href(&peer_href), peer_href);

    // Remote step-up sends empty JSON body and never attaches Server A's local password header.
    let (remote_body, remote_header) = backup_download_auth_request(true, "local-secret");
    assert_eq!(remote_body, json!({}));
    assert!(!remote_header);

    let (local_body, local_header) = backup_download_auth_request(false, "local-secret");
    assert_eq!(local_body, json!({"password": "local-secret"}));
    assert!(local_header);

    assert_eq!(
        backup_download_href_for_server(Some("media-2"), &api_path),
        "/api/v1/peers/media-2/admin/backup/download/snap%202026.sqlite"
    );
    assert_eq!(backup_download_href_for_server(None, &api_path), api_path);
}

#[test]
fn backups_list_newest_first_and_unreadable_times_last() {
    let backups: Vec<BackupFile> = serde_json::from_value(json!([
        {"filename": "b.sqlite", "timestamp": "2026-01-01T00:00:00Z"},
        {"filename": "unknown.sqlite", "timestamp": ""},
        {"filename": "c.sqlite", "timestamp": "2026-01-02T00:00:00+00:00"},
        {"filename": "a.sqlite", "timestamp": "2026-01-01T00:00:00Z"},
    ]))
    .unwrap();
    let names: Vec<String> = newest_first(backups)
        .into_iter()
        .map(|backup| backup.filename)
        .collect();
    assert_eq!(
        names,
        ["c.sqlite", "b.sqlite", "a.sqlite", "unknown.sqlite"]
    );
}

#[test]
fn a_schedule_receipt_keeps_what_it_does_not_mention() {
    let read = |body: Value| serde_json::from_value::<BackupSchedule>(body).unwrap();
    let mut schedule = Some(read(json!({
        "mode": "manual", "running": false,
        "optimal_window": {
            "hour": 3, "optimal_hour": 3, "confidence": 0.5, "source": "metrics_history",
            "sample_count": 10, "distinct_hours": 4, "avg_cpu_pct": 1.5, "avg_memory_pct": 20.0,
            "combined_load_score": 7.25, "reason": "Quietest",
        },
    })));
    apply_schedule_receipt(
        &mut schedule,
        read(json!({"mode": "smart", "running": true, "next_backup_at": "2026-01-02T03:00:00Z"})),
    );
    assert_eq!(schedule_mode(&schedule), "smart");
    assert_eq!(next_backup_at(&schedule), Some("2026-01-02T03:00:00Z"));
    let window = schedule.as_ref().unwrap().optimal_window.as_ref();
    assert_eq!(window.unwrap().optimal_hour, 3);

    // The answer to switching back clears the next run.
    apply_schedule_receipt(
        &mut schedule,
        read(json!({"mode": "manual", "running": false, "next_backup_at": ""})),
    );
    assert_eq!(schedule_mode(&schedule), "manual");
    assert_eq!(next_backup_at(&schedule), Some(""));

    // Before the schedule was read, a receipt is all there is to show.
    let mut unread = None;
    apply_schedule_receipt(&mut unread, read(json!({"mode": "weekly"})));
    assert_eq!(schedule_mode(&unread), "weekly");
}
