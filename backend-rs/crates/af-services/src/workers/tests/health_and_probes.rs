use super::*;

#[cfg(unix)]
#[test]
fn heal_state_survives_unknown_and_active_lifecycle_until_recovery() {
    use crate::inventory_regressions::{isolated, Fixture};
    use std::os::unix::fs::PermissionsExt;
    let name = "workers::tests::health_and_probes::heal_state_survives_unknown_and_active_lifecycle_until_recovery";
    if !isolated(name) {
        return;
    }
    let fixture = Fixture::new();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let exhausted = ServiceHealState {
        failure_count: MAX_HEAL_RETRIES,
        exhausted: true,
        next_retry_at: Some(Instant::now() + Duration::from_secs(300)),
    };
    let backed_off = ServiceHealState {
        failure_count: 2,
        exhausted: false,
        next_retry_at: Some(Instant::now() + Duration::from_secs(300)),
    };
    let seeded = HashMap::from([
        ("fixture-main".to_string(), exhausted.clone()),
        ("apache2".to_string(), exhausted.clone()),
        ("aetherflow-runner".to_string(), backed_off),
        ("retired-unit".to_string(), exhausted.clone()),
    ]);
    *HEAL_STATES.lock().unwrap() = seeded.clone();
    let hidden = fixture.journal.with_extension("unavailable");
    std::fs::rename(&fixture.journal, &hidden).unwrap();
    runtime.block_on(perform_heal_check());
    assert_eq!(*HEAL_STATES.lock().unwrap(), seeded);
    assert!(!fixture.calls.exists());
    std::fs::rename(&hidden, &fixture.journal).unwrap();
    let job = crate::PackageJobInfo {
        job_id: "seeded-heal-job".into(),
        package_id: "fixture".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 0,
        last_line: String::new(),
        started_at: Utc::now().to_rfc3339(),
        expected_target_version: None,
    };
    assert!(crate::try_start_package_job(job));
    runtime.block_on(perform_heal_check());
    assert_eq!(*HEAL_STATES.lock().unwrap(), seeded);
    assert!(!fixture.calls.exists());
    crate::finish_package_job("fixture", "update", true, "", "seeded-heal-job").unwrap();
    std::fs::write(&fixture.catalog, "corrupt").unwrap();
    runtime.block_on(perform_heal_check());
    assert_eq!(*HEAL_STATES.lock().unwrap(), seeded);
    fixture.write_packages(&[Fixture::package("fixture", "systemd", "fixture-main")]);
    let install = fixture.root.join("install");
    std::fs::set_permissions(&install, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        std::fs::symlink_metadata(install.join(".fixture.lock"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::PermissionDenied,
    );
    runtime.block_on(perform_heal_check());
    std::fs::set_permissions(&install, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(*HEAL_STATES.lock().unwrap(), seeded);
    assert!(!fixture.calls.exists());
    fixture.command("systemctl", "printf '%s\\n' \"$*\" >> \"$AF_STATUS_CALLS\"\ncase \"$1 $2\" in 'is-active fixture-main') echo inactive; exit 3;; is-active*) echo active;; show*) printf 'LoadState=loaded\\nType=simple\\n';; *) exit 92;; esac\n");
    runtime.block_on(perform_heal_check());
    {
        let states = HEAL_STATES.lock().unwrap();
        assert_eq!(states["fixture-main"], exhausted);
        assert_eq!(states["apache2"], ServiceHealState::default());
        assert_eq!(states["aetherflow-runner"], ServiceHealState::default());
        assert!(!states.contains_key("retired-unit"));
    }
    fixture.command("systemctl", "printf '%s\\n' \"$*\" >> \"$AF_STATUS_CALLS\"\ntest \"$1\" = is-active || exit 92\necho active\n");
    runtime.block_on(perform_heal_check());
    assert_eq!(
        HEAL_STATES.lock().unwrap()["fixture-main"],
        ServiceHealState::default()
    );
    let suspended = HashMap::from([
        (
            "apache2".to_string(),
            ServiceHealState {
                failure_count: 1,
                next_retry_at: None,
                exhausted: false,
            },
        ),
        ("fixture-main".to_string(), exhausted),
    ]);
    *HEAL_STATES.lock().unwrap() = suspended.clone();
    fixture.command("systemctl", "printf '%s\\n' \"$*\" >> \"$AF_STATUS_CALLS\"\ncase \"$1\" in is-active) echo inactive; exit 3;; show) printf 'LoadState=loaded\\nType=simple\\n';; *) exit 92;; esac\n");
    let local_guard = crate::PACKAGE_LIFECYCLE_MUTEX.try_lock().unwrap();
    runtime.block_on(perform_heal_check());
    assert_eq!(*HEAL_STATES.lock().unwrap(), suspended);
    drop(local_guard);
    let calls = std::fs::read_to_string(&fixture.calls).unwrap();
    assert!(calls
        .lines()
        .all(|call| call.starts_with("is-active ") || call.starts_with("show ")));
    println!("seeded exhausted budgets, notification flag and retry deadlines survive journal/catalog uncertainty and active jobs; only recovered/deleted units reset");
}

#[cfg(unix)]
#[test]
fn heal_poll_is_read_only_and_unknown_snapshots_skip_controls() {
    let name = "workers::tests::health_and_probes::heal_poll_is_read_only_and_unknown_snapshots_skip_controls";
    if std::env::var("AF_HEAL_POLL_TEST_CHILD").as_deref() != Ok(name) {
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("AF_HEAL_POLL_TEST_CHILD", name)
            .status()
            .unwrap()
            .success());
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("af-heal-poll-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("AETHERFLOW_FS_ROOT", &root);
    std::env::set_var("AETHERFLOW_RELEASE_ROOT", &root);
    let catalog = root.join("packages.json");
    std::fs::write(
        &catalog,
        serde_json::to_string(&[af_models::Package {
            name: "fixture".into(),
            service_name: "fixture".into(),
            service_type: "systemd".into(),
            lock_file: "/install/.fixture.lock".into(),
            ..Default::default()
        }])
        .unwrap(),
    )
    .unwrap();
    std::env::set_var("AETHERFLOW_PACKAGES_CONFIG", catalog);
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let path = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::initialize_package_jobs(rusqlite::Connection::open(&path).unwrap()).unwrap();
    let controls = root.join("bin");
    std::fs::create_dir(&controls).unwrap();
    let calls = root.join("calls");
    let ctl = controls.join("systemctl");
    std::fs::write(&ctl, "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$AF_HEAL_CALLS\"\ncase \"$1\" in is-active) echo active;; *) exit 92;; esac\n").unwrap();
    std::fs::set_permissions(&ctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("AF_HEAL_CALLS", &calls);
    std::env::set_var(
        "PATH",
        format!("{}:{}", controls.display(), std::env::var("PATH").unwrap()),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // Healthy observations still run while genuine mutations own both locks.
    let admission = af_runner::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    let local = crate::PACKAGE_LIFECYCLE_MUTEX.try_lock().unwrap();
    runtime.block_on(perform_heal_check());
    let observed = std::fs::read_to_string(&calls).unwrap_or_default();
    assert_eq!(
        observed.lines().count(),
        2,
        "healthy polling must not take mutation locks: {observed}"
    );
    assert!(observed.lines().all(|line| line.starts_with("is-active ")));
    drop(local);
    drop(admission);
    std::fs::remove_file(&calls).unwrap();
    let info = crate::PackageJobInfo {
        job_id: "heal-poll-active".into(),
        package_id: "fixture".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 10,
        last_line: String::new(),
        started_at: chrono::Utc::now().to_rfc3339(),
        expected_target_version: None,
    };
    assert!(crate::try_start_package_job(info));
    runtime.block_on(perform_heal_check());
    assert!(!calls.exists(), "a real active job excludes heal checks");
    crate::finish_package_job("fixture", "update", true, "", "heal-poll-active").unwrap();
    // A missing journal is unknown, not an empty service inventory.
    let hidden = path.with_extension("temporarily-unavailable");
    std::fs::rename(&path, &hidden).unwrap();
    assert!(crate::get_active_services().is_err());
    runtime.block_on(perform_heal_check());
    assert!(
        !calls.exists(),
        "unknown state must not attempt service controls"
    );
    std::fs::rename(&hidden, &path).unwrap();
    runtime.block_on(perform_heal_check());
    assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 2);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
struct ProbeCleanup(std::path::PathBuf);

#[cfg(target_os = "linux")]
impl ProbeCleanup {
    fn processes(&self) -> Vec<u32> {
        std::fs::read_dir(&self.0)
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "pids")
            })
            .flat_map(|entry| {
                std::fs::read_to_string(entry.path())
                    .unwrap()
                    .split_whitespace()
                    .map(|pid| pid.parse::<u32>().unwrap())
                    .collect::<Vec<_>>()
            })
            .collect()
    }
    fn live(&self) -> Vec<u32> {
        self.processes()
            .into_iter()
            .filter(|pid| {
                std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .ok()
                    .and_then(|stat| {
                        stat.rsplit_once(") ")
                            .map(|(_, fields)| !fields.starts_with('Z') && !fields.starts_with('X'))
                    })
                    .unwrap_or(false)
            })
            .collect()
    }
}

#[cfg(target_os = "linux")]
impl Drop for ProbeCleanup {
    fn drop(&mut self) {
        for pid in self.live() {
            // Only PIDs published by this disposable fixture are eligible.
            let _ = std::process::Command::new("/bin/kill")
                .args(["-KILL", "--", &pid.to_string()])
                .status();
        }
    }
}

#[cfg(target_os = "linux")]
fn slow_update_helpers(fixture: &crate::inventory_regressions::Fixture) -> ProbeCleanup {
    for name in ["dpkg-query", "apt-cache", "git", "fixture-version"] {
        fixture.command(name, r#"exec /usr/bin/python3 -c 'import os,pathlib,signal,subprocess,sys
root=pathlib.Path(os.environ.get("AF_UPDATE_PROBE_ROOT") or os.environ["AETHERFLOW_FS_ROOT"])
child=subprocess.Popen([sys.executable,"-c","import signal; signal.pause()"])
(root/(str(os.getpid())+".pids")).write_text(str(os.getpid())+" "+str(child.pid))
if os.environ.get("AF_UPDATE_PROBE_OVERFLOW"): sys.stdout.write("x"*(2*1024*1024)); sys.stdout.flush()
signal.pause()'
"#);
    }
    std::env::set_var("AF_UPDATE_PROBE_ROOT", &fixture.root);
    ProbeCleanup(fixture.root.clone())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn version_probe_cancellation_and_overflow_retain_cleanup_ownership() {
    use crate::inventory_regressions::{isolated, Fixture};
    let name = "workers::tests::health_and_probes::version_probe_cancellation_and_overflow_retain_cleanup_ownership";
    if !isolated(name) {
        return;
    }
    let fixture = Fixture::new();
    let cleanup = slow_update_helpers(&fixture);
    let task = tokio::spawn(update_probe_output(
        Command::new("fixture-version"),
        Duration::from_secs(30),
    ));
    let ready = Instant::now() + Duration::from_secs(3);
    while cleanup.processes().is_empty() && Instant::now() < ready {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(cleanup.processes().len(), 2);
    task.abort();
    let _ = task.await;
    let cleaned = Instant::now() + Duration::from_secs(2);
    while !cleanup.live().is_empty() && Instant::now() < cleaned {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(cleanup.live().is_empty(), "cancelled helper survived");
    std::env::set_var("AF_UPDATE_PROBE_OVERFLOW", "1");
    let result = update_probe_output(Command::new("fixture-version"), Duration::from_secs(5)).await;
    assert!(result.is_err());
    assert!(cleanup.live().is_empty(), "oversized helper survived");
}

#[test]
fn update_failures_never_copy_command_diagnostics_into_status() {
    let record = build_package_update_record(
        "fixture",
        true,
        Err(anyhow::anyhow!(
            "SYNTHETIC_PRIVATE_DIAGNOSTIC /etc/private/config"
        )),
        Err(anyhow::anyhow!(
            "remote endpoint returned SYNTHETIC_PRIVATE_DIAGNOSTIC"
        )),
        None,
        "2026-11-06T00:00:00Z".into(),
    );
    assert_eq!(
        record.error,
        "Installed version could not be confirmed; Latest version could not be confirmed"
    );
    assert!(!serde_json::to_string(&record)
        .unwrap()
        .contains("SYNTHETIC_PRIVATE_DIAGNOSTIC"));
}
