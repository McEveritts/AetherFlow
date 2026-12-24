use super::*;

#[cfg(unix)]
#[tokio::test]
async fn local_service_guardian_outlives_parent_guard_without_leaking_into_daemon() {
    use tokio::io::AsyncReadExt;
    let root = env::temp_dir().join(format!("af-service-guardian-{}", uuid::Uuid::new_v4()));
    let path = root.join("maintenance.lock");
    let guard = af_release::ReleaseLockGuard::acquire(&path, std::time::Duration::ZERO).unwrap();
    let mut command = guarded_service_command(&guard, "/bin/sh", &[
        "-c", "test ! -e /proc/self/fd/\"$AF_MAINTENANCE_GUARD_FD\" || exit 92; printf ready; /bin/cat",
    ]).unwrap();
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    drop(command);
    let mut ready = [0u8; 5];
    child
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut ready)
        .await
        .unwrap();
    assert_eq!(&ready, b"ready");
    drop(guard);
    assert!(af_release::ReleaseLockGuard::acquire(&path, std::time::Duration::ZERO).is_err());
    drop(child.stdin.take());
    assert!(child.wait().await.unwrap().success());
    drop(af_release::ReleaseLockGuard::acquire(&path, std::time::Duration::ZERO).unwrap());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn test_validate_server_url_blocks_ssrf() {
    assert!(validate_server_url("http://127.0.0.1:8096").is_ok());
    assert!(validate_server_url("http://169.254.169.254/latest/meta-data").is_err());
    assert!(validate_server_url("http://168.63.129.16/machine").is_err());
    assert!(validate_server_url("http://[64:ff9b::a9fe:a9fe]/latest/meta-data").is_err());
    assert!(validate_server_url("http://[64:ff9b:1::a9fe:a9fe]/latest/meta-data").is_err());
    assert!(validate_server_url("http://[2002:a9fe:a9fe::1]/latest/meta-data").is_err());
    assert!(validate_server_url("http://[100::1]:8096").is_err());
    assert!(validate_server_url("http://metadata.google.internal").is_err());
}

#[test]
fn test_service_control_target_is_limited_to_card_units() {
    // Core cards control only themselves.
    assert_eq!(
        authorize_service_control_target("AetherFlow API", "aetherflow-api", "systemd").unwrap(),
        "aetherflow-api"
    );
    assert_eq!(
        authorize_service_control_target("Apache2 Web Server", "apache2", "systemd").unwrap(),
        "apache2"
    );
    assert!(authorize_service_control_target("AetherFlow API", "ssh", "systemd").is_err());
    assert!(
        authorize_service_control_target("apache2", "aetherflow-runner", "systemd-unit").is_err()
    );

    // Package cards control their own primary and companion units only.
    assert_eq!(
        authorize_service_control_target("sonarr", "sonarr", "systemd").unwrap(),
        "sonarr"
    );
    assert_eq!(
        authorize_service_control_target("sonarr", "", "systemd").unwrap(),
        "sonarr"
    );
    assert_eq!(
        authorize_service_control_target("sonarr", "sonarr.service", "systemd-unit").unwrap(),
        "sonarr.service"
    );
    for foreign in [
        "ssh",
        "sshd",
        "aetherflow-runner",
        "aetherflow-api",
        "radarr",
        "apache2",
    ] {
        assert!(
            authorize_service_control_target("sonarr", foreign, "systemd-unit").is_err(),
            "sonarr card must not control {}",
            foreign
        );
        assert!(
            authorize_service_control_target("sonarr", foreign, "systemd").is_err(),
            "sonarr card must not control {}",
            foreign
        );
    }
    assert_eq!(
        authorize_service_control_target(
            "paperless-ngx",
            "paperless-worker.service",
            "systemd-unit"
        )
        .unwrap(),
        "paperless-worker.service"
    );
    // Shared-vhost packages cannot reach the shared Apache daemon.
    assert!(authorize_service_control_target("nextcloud", "apache2", "systemd-unit").is_err());
    // Unknown cards are not a back door to arbitrary units.
    assert!(authorize_service_control_target("sshd", "sshd", "systemd").is_err());
    assert!(authorize_service_control_target("", "", "systemd").is_err());
}

#[cfg(unix)]
#[test]
fn catalog_reader_rejects_leaf_symlinks_and_directories() {
    let dir = std::env::temp_dir().join(format!("af-cat-sym-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let real_file = dir.join("real.json");
    std::fs::write(&real_file, "[]").unwrap();
    let sym_file = dir.join("sym.json");
    std::os::unix::fs::symlink(&real_file, &sym_file).unwrap();

    assert_eq!(read_catalog_file(&real_file).unwrap(), "[]");
    assert!(read_catalog_file(&sym_file).is_err());
    assert!(read_catalog_file(&dir).is_err());
    assert!(af_runner::open_and_read_regular_config(&sym_file).is_err());
    assert!(af_runner::open_and_read_regular_config(&dir).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_forbidden_streaming_ip_allows_tailscale_cgnat_and_blocks_metadata() {
    let name = "tests::test_forbidden_streaming_ip_allows_tailscale_cgnat_and_blocks_metadata";
    if !crate::inventory_regressions::isolated(name) {
        return;
    }
    env::remove_var("AETHERFLOW_BLOCK_CGNAT");
    assert!(!forbidden_streaming_ip("100.64.0.1".parse().unwrap()));
    assert!(!forbidden_streaming_ip("100.127.255.254".parse().unwrap()));
    assert!(forbidden_streaming_ip("169.254.169.254".parse().unwrap()));
    assert!(forbidden_streaming_ip("168.63.129.16".parse().unwrap()));

    env::set_var("AETHERFLOW_BLOCK_CGNAT", "1");
    assert!(forbidden_streaming_ip("100.64.0.1".parse().unwrap()));
    assert!(forbidden_streaming_ip("169.254.169.254".parse().unwrap()));
    assert!(forbidden_streaming_ip("168.63.129.16".parse().unwrap()));
    env::remove_var("AETHERFLOW_BLOCK_CGNAT");
}

#[test]
fn gitlab_keeps_running_through_its_own_pre_upgrade_backup() {
    for name in ["gitlab", "gitlab-runsvdir", "gitlab-runsvdir.service"] {
        assert_eq!(resolve_canonical_service_id(name), "gitlab", "{name}");
        assert!(!should_pre_stop_on_update(name), "{name}");
        assert_eq!(resolve_service_units(name), ["gitlab-runsvdir"], "{name}");
    }
    assert_eq!(resolve_service_bind_scope("gitlab"), "loopback");
    assert!(should_pre_stop_on_update("gitea"));
}

#[test]
fn tailremote_runs_one_loopback_unit_published_by_tailscale_serve() {
    for name in ["tailremote", "af-tailremote", "af-tailremote.service"] {
        assert_eq!(resolve_canonical_service_id(name), "tailremote", "{name}");
        assert_eq!(resolve_service_units(name), ["af-tailremote"], "{name}");
    }
    assert_eq!(resolve_service_bind_scope("tailremote"), "loopback");
}

#[test]
fn mopidy_timer_and_scan_oneshot_policies_match_timer_managed_apps() {
    let mut catalog: Vec<Package> = serde_json::from_str(EMBEDDED_PACKAGES_JSON).unwrap();
    let auto_map: HashMap<String, PackageAutomation> =
        serde_json::from_str(EMBEDDED_AUTOMATION_JSON).unwrap();
    for pkg in &mut catalog {
        if let Some(auto) = auto_map.get(&pkg.name) {
            af_models::merge_package_automation(pkg, auto);
        }
    }

    for name in [
        "af-mopidy-scan",
        "af-mopidy-scan.service",
        "af-mopidy-scan.timer",
    ] {
        assert_eq!(
            crate::service_status::resolve_canonical_service_id_with_catalog(name, &catalog),
            "mopidy",
            "{name}"
        );
    }
    assert_eq!(
        crate::service_status::resolve_canonical_service_id_with_catalog(
            "af-goaccess-checkpoint.timer",
            &catalog
        ),
        "goaccess"
    );

    let policies =
        crate::service_status::service_component_policies_with_catalog("mopidy", false, &catalog);
    assert!(policies
        .iter()
        .any(|p| p.unit == "mopidy" && p.role == "required"));
    assert!(policies
        .iter()
        .any(|p| p.unit == "af-mopidy-scan.timer" && p.role == "timer"));
    assert!(policies
        .iter()
        .any(|p| p.unit == "af-mopidy-scan" && p.role == "oneshot"));

    // Verify start skips the 6h oneshot while stop quiesces timer + oneshot + daemon.
    let filter_action = |action: &str| -> Vec<String> {
        policies
            .iter()
            .filter(|p| match p.role {
                "required" | "timer" | "socket" => true,
                "optional" => p.configured || action == "stop",
                "oneshot" => action == "stop",
                _ => true,
            })
            .map(|p| p.unit.clone())
            .collect()
    };
    let start_units = filter_action("start");
    assert!(start_units.contains(&"mopidy".to_string()));
    assert!(start_units.contains(&"af-mopidy-scan.timer".to_string()));
    assert!(
        !start_units.contains(&"af-mopidy-scan".to_string()),
        "start must not synchronously invoke the 6h library scan oneshot"
    );

    let stop_units = filter_action("stop");
    assert!(stop_units.contains(&"af-mopidy-scan.timer".to_string()));
    assert!(stop_units.contains(&"af-mopidy-scan".to_string()));
    assert!(stop_units.contains(&"mopidy".to_string()));
}
