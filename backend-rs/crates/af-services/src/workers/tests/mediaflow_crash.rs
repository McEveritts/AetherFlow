#![cfg(target_os = "linux")]
use super::mediaflow_and_backup::insert_pinned_mediaflow_approved;
use super::*;
use af_models::api_mediaflow::MediaflowProgressEvent;
use std::os::unix::fs::PermissionsExt;

async fn until(condition: impl Fn() -> bool) {
    while !condition() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_crash_during_a_transcode_ends_the_job_and_its_progress_stream() {
    if !crate::inventory_regressions::isolated(
        "workers::tests::mediaflow_crash::a_crash_during_a_transcode_ends_the_job_and_its_progress_stream",
    ) {
        return;
    }
    let root = env::temp_dir().join(format!("af-mf-crash-{}", uuid::Uuid::new_v4()));
    let (bin, media) = (root.join("bin"), root.join("media"));
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&media).unwrap();
    for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
        env::set_var(key, root.join("aetherflow.sqlite"));
    }
    env::set_var("AF_ALLOWED_FS_ROOTS", &media);
    let pid_file = root.join("ffmpeg.pid");
    env::set_var("AF_TEST_PID_FILE", &pid_file);
    for (name, script) in [
        (
            "ffmpeg",
            "#!/bin/sh\necho $$ > \"$AF_TEST_PID_FILE.new\"\nmv \"$AF_TEST_PID_FILE.new\" \"$AF_TEST_PID_FILE\"\nexec sleep 60\n",
        ),
        ("ffprobe", "#!/bin/sh\necho 12.0\n"),
    ] {
        fs::write(bin.join(name), script).unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = env::var("PATH").unwrap();
    env::set_var("PATH", format!("{}:{path}", bin.display()));
    af_db::init_db().unwrap();
    let movie = media.join("movie.mp4");
    fs::write(&movie, b"original").unwrap();
    insert_pinned_mediaflow_approved(&af_db::get_conn().unwrap(), Some(1), &movie);

    let mut progress = subscribe_mediaflow_progress();
    let mut started_before = false;
    let ffmpeg_started = pid_file.clone();
    // The same steps as the real worker, which crashes once while ffmpeg runs.
    let worker = crate::spawn_supervised("test", move || {
        let crash = !std::mem::replace(&mut started_before, true);
        let ffmpeg_started = ffmpeg_started.clone();
        async move {
            reconcile_mediaflow_startup();
            if crash {
                tokio::select! {
                    _ = process_next_mediaflow_job() => {}
                    _ = until(|| ffmpeg_started.exists()) => panic!("injected crash"),
                }
            }
        }
    });
    worker.await.unwrap();

    let mut events = Vec::new();
    while let Ok(event) = progress.try_recv() {
        events.push(serde_json::from_str::<MediaflowProgressEvent>(&event).unwrap());
    }
    let statuses: Vec<_> = events.iter().map(|event| event.status.as_str()).collect();
    assert_eq!(statuses, ["running", "failed"]);
    assert_eq!(events[1].file.as_deref(), movie.to_str());
    let status: String = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT status FROM mediaflow_queue WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "FAILED");

    // The crash took ffmpeg and its partial output along, and the original is untouched.
    let pid = fs::read_to_string(&pid_file).unwrap();
    let process = Path::new("/proc").join(pid.trim());
    tokio::time::timeout(Duration::from_secs(10), until(|| !process.exists()))
        .await
        .expect("ffmpeg must not outlive the job");
    let left: Vec<_> = fs::read_dir(&media)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["movie.mp4"]);
    assert_eq!(fs::read(&movie).unwrap(), b"original");
    let _ = fs::remove_dir_all(&root);
}
