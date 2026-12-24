use super::*;

#[test]
fn test_smart_backup_honors_persisted_next_run_and_acquires_lock() {
    let name = "workers::tests::mediaflow_and_backup::test_smart_backup_honors_persisted_next_run_and_acquires_lock";
    if !crate::inventory_regressions::isolated(name) {
        return;
    }
    let root = env::temp_dir().join(format!("af-smart-backup-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let db_path = root.join("aetherflow.sqlite");
    for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
        env::set_var(key, &db_path);
    }
    env::set_var("AETHERFLOW_BACKUP_DIR", root.join("backups"));
    af_db::init_db().unwrap();
    ensure_smart_backup_columns();

    // Future backup_next_run_at must prevent running prematurely
    let future = (Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "UPDATE settings SET smart_backup_enabled = 'true', smart_backup_hour = ?1, smart_backup_last_run = '', backup_schedule_mode = 'smart', backup_next_run_at = ?2 WHERE id = 1",
            params![Utc::now().hour() as i64, future],
        )
        .unwrap();
    }
    check_and_run_smart_backup();
    assert!(!root.join("backups").exists());

    // Past backup_next_run_at must run and create a verified snapshot
    let past = (Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "UPDATE settings SET backup_next_run_at = ?1 WHERE id = 1",
            params![past],
        )
        .unwrap();
    }
    check_and_run_smart_backup();
    let backups: Vec<_> = fs::read_dir(root.join("backups"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("sqlite"))
        .collect();
    assert_eq!(backups.len(), 1);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn test_reconcile_mediaflow_startup_marks_stranded_processing_and_cleans_temps() {
    let name = "workers::tests::mediaflow_and_backup::test_reconcile_mediaflow_startup_marks_stranded_processing_and_cleans_temps";
    if !crate::inventory_regressions::isolated(name) {
        return;
    }
    let root = env::temp_dir().join(format!("af-mf-reconcile-{}", uuid::Uuid::new_v4()));
    let media = root.join("media");
    let trash = media.join(".mediaflow_trash");
    fs::create_dir_all(&trash).unwrap();
    let db_path = root.join("aetherflow.sqlite");
    for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
        env::set_var(key, &db_path);
    }
    env::set_var("AF_ALLOWED_FS_ROOTS", &media);
    env::set_var("MEDIAFLOW_TRASH_RETENTION_SECS", "0");
    af_db::init_db().unwrap();

    let movie = media.join("sample.mkv");
    fs::write(&movie, b"video").unwrap();
    let stale_tmp = media.join(".tmp_mediaflow_77.mkv");
    fs::write(&stale_tmp, b"partial").unwrap();
    let stale_current = media.join(format!(
        ".tmp_mediaflow_77_{}.mkv",
        uuid::Uuid::new_v4().simple()
    ));
    fs::write(&stale_current, b"partial").unwrap();
    let unrelated = [
        media.join(".other-encoder.tmp.mkv"),
        media.join(".tmp_mediaflow_77_notes.mkv"),
        media.join(".tmp_mediaflow_78.mkv"),
        media.join(".tmp_mediaflow_770.mkv"),
    ];
    for path in &unrelated {
        fs::write(path, b"keep").unwrap();
    }
    let expired_trash = trash.join("77_old.mkv");
    fs::write(&expired_trash, b"trashed").unwrap();
    let expired_meta = trash.join("77_old.mkv.meta.json");
    fs::write(
        &expired_meta,
        serde_json::to_vec(&MediaflowTrashMeta {
            job_id: 77,
            trashed_at_unix: Utc::now().timestamp() - 3600,
            original_name: "old.mkv".to_string(),
        })
        .unwrap(),
    )
    .unwrap();
    let unverified_trash = trash.join("77_unverified.mkv");
    fs::write(&unverified_trash, b"keep-without-meta").unwrap();

    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT INTO mediaflow_queue (id, file_path, status) VALUES (77, ?1, 'PROCESSING')",
            params![movie.to_string_lossy().to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mediaflow_queue (id, file_path, status) VALUES (78, ?1, 'COMPLETED')",
            params![media.join("previous.mkv").to_string_lossy().as_ref()],
        )
        .unwrap();
    }

    reconcile_mediaflow_startup();

    let (status, err_log): (String, String) = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT status, error_log FROM mediaflow_queue WHERE id = 77",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "FAILED");
    assert_eq!(err_log, "Interrupted by service restart");
    assert!(!stale_tmp.exists());
    assert!(!stale_current.exists());
    for path in &unrelated {
        assert_eq!(fs::read(path).unwrap(), b"keep", "{}", path.display());
    }
    assert!(!expired_trash.exists());
    assert!(!expired_meta.exists());
    assert!(
        unverified_trash.exists(),
        "trash entries lacking verified .meta.json must never be deleted"
    );
    assert!(movie.exists());

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test]
async fn test_mediaflow_mid_transcode_source_replacement_preserves_replacement_untouched() {
    let name = "workers::tests::mediaflow_and_backup::test_mediaflow_mid_transcode_source_replacement_preserves_replacement_untouched";
    if std::env::var("AF_MEDIAFLOW_SWAP_CHILD").as_deref() != Ok(name) {
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("AF_MEDIAFLOW_SWAP_CHILD", name)
            .status()
            .unwrap()
            .success());
        return;
    }
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let root = env::temp_dir().join(format!("af-mf-swap-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::create_dir_all(root.join("media")).unwrap();
    let db_path = root.join("aetherflow.sqlite");
    for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
        env::set_var(key, &db_path);
    }
    env::set_var("AF_ALLOWED_FS_ROOTS", root.join("media"));
    af_db::init_db().unwrap();

    let src_file = root.join("media/movie.mp4");
    fs::write(&src_file, b"original-v1-video-payload").unwrap();

    // Fake ffmpeg verifies pinned `/proc/self/fd/<fd>` input, atomically swaps `movie.mp4` mid-transcode
    // when AF_SWAP_TARGET is set, and writes transcoded bytes into the exclusive 0600 temp file.
    let fake_ffmpeg = root.join("bin/ffmpeg");
    fs::write(
        &fake_ffmpeg,
        "#!/bin/sh\nset -eu\nin_uri=\"\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"-i\" ]; then in_uri=\"$arg\"; fi\n  prev=\"$arg\"\n  out=\"$arg\"\ndone\nin_path=\"${in_uri#file:}\"\ncat \"$in_path\" > /dev/null\nif [ -n \"${AF_SWAP_TARGET:-}\" ]; then\n  printf 'upgraded-replacement-4k-remux' > \"${AF_SWAP_TARGET}.new\"\n  mv \"${AF_SWAP_TARGET}.new\" \"$AF_SWAP_TARGET\"\nfi\nout_path=\"${out#file:}\"\nprintf 'transcoded-hevc-stream-payload' > \"$out_path\"\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&fake_ffmpeg, fs::Permissions::from_mode(0o755)).unwrap();
    let fake_ffprobe = root.join("bin/ffprobe");
    fs::write(&fake_ffprobe, "#!/bin/sh\necho 12.0\n").unwrap();
    fs::set_permissions(&fake_ffprobe, fs::Permissions::from_mode(0o755)).unwrap();
    env::set_var(
        "PATH",
        format!(
            "{}:{}",
            root.join("bin").display(),
            env::var("PATH").unwrap()
        ),
    );
    env::set_var("AF_SWAP_TARGET", &src_file);

    {
        let conn = af_db::get_conn().unwrap();
        insert_pinned_mediaflow_approved(&conn, Some(1), &src_file);
    }

    assert!(process_next_mediaflow_job().await);

    // 1. Replacement file MUST remain completely untouched and never moved into `.mediaflow_trash`!
    assert_eq!(
        fs::read(&src_file).unwrap(),
        b"upgraded-replacement-4k-remux"
    );
    assert!(!root.join("media/movie_hevc.mkv").exists());
    let trash_dir = root.join("media/.mediaflow_trash");
    if trash_dir.exists() {
        assert_eq!(fs::read_dir(&trash_dir).unwrap().count(), 0);
    }
    // No leftover `.tmp_mediaflow_*` files
    let media_entries: Vec<String> = fs::read_dir(root.join("media"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(media_entries, vec!["movie.mp4".to_string()]);

    let (status, err_log): (String, String) = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT status, error_log FROM mediaflow_queue WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "FAILED");
    assert_eq!(err_log, MEDIAFLOW_SOURCE_CHANGED_CONFLICT_MSG);

    // 2. Normal un-swapped job succeeds end-to-end with pinned dirfd + random 0600 temp file
    env::remove_var("AF_SWAP_TARGET");
    let src_ok = root.join("media/clean.mp4");
    fs::write(&src_ok, b"untouched-original-source").unwrap();
    let orig_ino = fs::symlink_metadata(&src_ok).unwrap().ino();
    {
        let conn = af_db::get_conn().unwrap();
        insert_pinned_mediaflow_approved(&conn, Some(2), &src_ok);
    }
    assert!(process_next_mediaflow_job().await);
    assert!(!src_ok.exists());
    assert_eq!(
        fs::read(root.join("media/clean_hevc.mkv")).unwrap(),
        b"transcoded-hevc-stream-payload"
    );
    let trashed_ino = fs::symlink_metadata(root.join("media/.mediaflow_trash/2_clean.mp4"))
        .unwrap()
        .ino();
    assert_eq!(trashed_ino, orig_ino);

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn test_heal_auto_approve_false_queues_deduplicated_action_and_notifies_all_admins() {
    use crate::inventory_regressions::{isolated, Fixture};
    let name = "workers::tests::mediaflow_and_backup::test_heal_auto_approve_false_queues_deduplicated_action_and_notifies_all_admins";
    if !isolated(name) {
        return;
    }
    let fixture = Fixture::new();
    let db_path = fixture.root.join("heal-admins.sqlite");
    for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
        env::set_var(key, &db_path);
    }
    env::remove_var("AF_HEAL_AUTO_APPROVE");
    af_db::init_db().unwrap();

    {
        let conn = af_db::get_conn().unwrap();
        conn.execute("DELETE FROM users", []).unwrap();
        conn.execute(
            "INSERT INTO users (id, username, password_hash, role) VALUES (10, 'admin_a', 'x', 'admin'), (20, 'admin_b', 'x', 'admin'), (30, 'viewer_c', 'x', 'user')",
            [],
        )
        .unwrap();
    }

    fixture.write_packages(&[Fixture::package("fixture", "systemd", "fixture-main")]);
    fixture.command(
        "systemctl",
        "printf '%s\\n' \"$*\" >> \"$AF_STATUS_CALLS\"\ncase \"$1 $2\" in 'is-active fixture-main') echo inactive; exit 3;; is-active*) echo active;; show*) printf 'LoadState=loaded\\nType=simple\\n';; *) exit 92;; esac\n",
    );

    let runtime = tokio::runtime::Runtime::new().unwrap();
    *HEAL_STATES.lock().unwrap() = HashMap::new();
    runtime.block_on(perform_heal_check());
    // Second tick must deduplicate pending action and avoid spamming notifications
    runtime.block_on(perform_heal_check());

    let conn = af_db::get_conn().unwrap();
    let pending_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pending_actions WHERE source = 'af-heal' AND action = 'systemctl restart fixture-main' AND status = 'pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending_count, 1);

    let mut notified_uids: Vec<i64> = Vec::new();
    let mut stmt = conn
        .prepare("SELECT user_id FROM notifications ORDER BY user_id ASC")
        .unwrap();
    for uid in stmt
        .query_map([], |r| r.get::<_, i64>(0))
        .unwrap()
        .flatten()
    {
        notified_uids.push(uid);
    }
    assert_eq!(notified_uids, vec![10, 20]);
}

pub(super) fn insert_pinned_mediaflow_approved(
    conn: &rusqlite::Connection,
    id: Option<i64>,
    file_path: &Path,
) {
    let pinned = open_and_pin_mediaflow_source(&file_path.to_string_lossy()).unwrap();
    let ident = &pinned.identity;
    let size = i64::try_from(ident.size).unwrap();
    if let Some(job_id) = id {
        conn.execute(
            "INSERT INTO mediaflow_queue (id, file_path, original_codec, original_size, status, source_dev, source_ino, source_size, source_mtime_sec, source_mtime_nsec, source_fingerprint)
             VALUES (?1, ?2, 'h264', ?3, 'APPROVED', ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                job_id,
                pinned.canon_src.to_string_lossy().to_string(),
                size,
                ident.dev as i64,
                ident.ino as i64,
                size,
                ident.mtime_sec,
                ident.mtime_nsec,
                ident.fingerprint,
            ],
        )
        .unwrap();
    } else {
        conn.execute(
            "INSERT INTO mediaflow_queue (file_path, original_codec, original_size, status, source_dev, source_ino, source_size, source_mtime_sec, source_mtime_nsec, source_fingerprint)
             VALUES (?1, 'h264', ?2, 'APPROVED', ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                pinned.canon_src.to_string_lossy().to_string(),
                size,
                ident.dev as i64,
                ident.ino as i64,
                size,
                ident.mtime_sec,
                ident.mtime_nsec,
                ident.fingerprint,
            ],
        )
        .unwrap();
    }
}
