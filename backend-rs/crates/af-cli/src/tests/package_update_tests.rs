use super::{MockRunnerTransport, TempTestDir, ENV_TEST_LOCK};
use crate::*;
use rusqlite::Connection;
use std::fs;

#[test]
fn package_update_target_version_parsing_probing_and_admit_fallback() {
    let _env_guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempTestDir::new("pkg-update-target");
    let root = tmp.path().join("rootfs");
    fs::create_dir_all(root.join("var/lib/aetherflow")).unwrap();
    let root_str = root.to_string_lossy().to_string();

    // 1. Explicit `--target-version <ver>` and `--target-version=<ver>`
    let inv_space = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "update",
        "sonarr",
        "--target-version",
        "4.0.10.2544",
    ])
    .unwrap();
    let transport = MockRunnerTransport::default();
    let env_space = execute_invocation(&inv_space, &transport);
    assert_eq!(env_space.status, "ok", "{}", env_space.message);
    let calls = transport.package_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].expected_target_version.as_deref(),
        Some("4.0.10.2544")
    );
    drop(calls);

    let inv_eq = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "package",
        "update",
        "radarr",
        "--target-version=5.14.0.9383",
    ])
    .unwrap();
    let env_eq = execute_invocation(&inv_eq, &transport);
    assert_eq!(env_eq.status, "ok", "{}", env_eq.message);
    let calls = transport.package_calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[1].expected_target_version.as_deref(),
        Some("5.14.0.9383")
    );
    drop(calls);

    // 2. Reject invalid `--target-version` tokens and `--target-version` without a package
    assert!(parse_cli_args(["update", "sonarr", "--target-version", "latest"]).is_err());
    assert!(parse_cli_args(["update", "sonarr", "--target-version=../etc/passwd"]).is_err());
    assert!(parse_cli_args(["update", "--target-version", "4.0.10"]).is_err());

    // 3. Omitted `--target-version`: never falls back to local installed probe version
    let probe_transport = MockRunnerTransport::default();
    probe_transport
        .probed_versions
        .lock()
        .unwrap()
        .insert("lidarr".to_string(), "2.8.2.4493".to_string());
    let inv_probe = parse_cli_args(["--json", "--root", &root_str, "update", "lidarr"]).unwrap();
    let env_probe = execute_invocation(&inv_probe, &probe_transport);
    assert_eq!(env_probe.status, "error");
    assert!(probe_transport.package_calls.lock().unwrap().is_empty());

    // 4. Omitted `--target-version`: resolves strictly from SQLite `app_updates.latest_version`
    let db_path = root.join("var/lib/aetherflow/aetherflow.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE app_updates (
            package_name TEXT PRIMARY KEY,
            installed_version TEXT DEFAULT '',
            latest_version TEXT DEFAULT ''
        );
        INSERT INTO app_updates (package_name, installed_version, latest_version)
        VALUES ('prowlarr', '1.25.0', '1.26.2.4852');",
    )
    .unwrap();
    drop(conn);

    let db_transport = MockRunnerTransport::default();
    let inv_db = parse_cli_args([
        "--json", "--root", &root_str, "package", "update", "prowlarr",
    ])
    .unwrap();
    let env_db = execute_invocation(&inv_db, &db_transport);
    assert_eq!(env_db.status, "ok", "{}", env_db.message);
    let db_target = db_transport.package_calls.lock().unwrap()[0]
        .expected_target_version
        .clone()
        .expect("sqlite target version must be populated");
    assert_eq!(db_target, "1.26.2.4852");
    assert!(af_release::lifecycle::validate_target_version(&db_target));

    // 5. Omitted `--target-version` with no upstream source fails closed instead of fabricating "0.0.0"
    let fallback_transport = MockRunnerTransport::default();
    let inv_fallback = parse_cli_args(["--json", "--root", &root_str, "update", "bazarr"]).unwrap();
    let env_fallback = execute_invocation(&inv_fallback, &fallback_transport);
    assert_eq!(env_fallback.status, "error");
    assert!(fallback_transport.package_calls.lock().unwrap().is_empty());
}

#[test]
fn legacy_receipt_parity_rejects_unsafe_locks_and_honors_custom_catalog_and_retained_ports() {
    let _env_guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempTestDir::new("legacy-receipt-parity");
    let root = tmp.path();
    let root_str = root.to_string_lossy().to_string();
    let transport = MockRunnerTransport::default();

    // 1. Retained SQLite ingress port takes precedence over stale legacy /etc/Swizzin lock port
    let swizzin_dir = root.join("etc/Swizzin");
    fs::create_dir_all(&swizzin_dir).unwrap();
    fs::write(swizzin_dir.join(".sonarr.lock"), b"PORT=18989\n").unwrap();
    let db_dir = root.join("var/lib/aetherflow");
    fs::create_dir_all(&db_dir).unwrap();
    let conn = Connection::open(db_dir.join("aetherflow.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE app_ingress_configs (app_name TEXT PRIMARY KEY, listen_port INTEGER);
         CREATE TABLE retained_app_ingress_configs (app_name TEXT PRIMARY KEY, config_json TEXT);
         INSERT INTO retained_app_ingress_configs (app_name, config_json)
         VALUES ('sonarr', '{\"app_name\":\"sonarr\",\"listen_port\":19111}');",
    )
    .unwrap();
    drop(conn);

    let install_inv = parse_cli_args(["--json", "--root", &root_str, "install", "sonarr"]).unwrap();
    let install_env = execute_invocation(&install_inv, &transport);
    assert_eq!(install_env.status, "ok", "{}", install_env.message);
    {
        let calls = transport.package_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].action, "reinstall");
        assert_eq!(calls[0].app_port, 19111);
    }

    // 2. Custom explicit catalog lock_file inside isolated root is honored without synthesizing /etc/Swizzin
    let cfg_dir = root.join("opt/AetherFlow/config");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("packages.json"),
        serde_json::to_vec(&serde_json::json!([{
            "name": "sonarr",
            "label": "Sonarr",
            "description": "custom lock fixture",
            "category": "test",
            "lock_file": "/custom/locks/.sonarr.receipt",
            "service_type": "systemd",
            "service_name": "sonarr",
            "default_port": 8989
        }]))
        .unwrap(),
    )
    .unwrap();
    fs::write(cfg_dir.join("package_automation.json"), "{}").unwrap();
    let custom_info =
        parse_cli_args(["--json", "--root", &root_str, "package", "info", "sonarr"]).unwrap();
    let custom_env = execute_invocation(&custom_info, &transport);
    assert_eq!(custom_env.status, "ok", "{}", custom_env.message);
    let custom_data = custom_env.data.as_ref().unwrap();
    assert_eq!(custom_data["installed"], false);
    assert_eq!(custom_data["legacy_receipt_present"], false);
    assert_eq!(
        custom_data["lock_path"],
        root.join("custom/locks/.sonarr.receipt")
            .to_string_lossy()
            .as_ref()
    );
    fs::create_dir_all(root.join("custom/locks")).unwrap();
    fs::write(root.join("custom/locks/.sonarr.receipt"), b"installed\n").unwrap();
    let custom_installed_env = execute_invocation(&custom_info, &transport);
    assert_eq!(custom_installed_env.status, "ok");
    assert_eq!(
        custom_installed_env.data.as_ref().unwrap()["installed"],
        true
    );

    // 3. Unsafe lock types (symlink and directory) are rejected fail-closed
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        fs::remove_file(cfg_dir.join("packages.json")).unwrap();
        let outside = root.join("outside-target");
        fs::write(&outside, b"PORT=19999\n").unwrap();
        fs::remove_file(swizzin_dir.join(".sonarr.lock")).unwrap();
        symlink(&outside, swizzin_dir.join(".sonarr.lock")).unwrap();
        let sym_info = execute_invocation(&custom_info, &transport);
        assert_eq!(sym_info.status, "error");
        assert!(
            sym_info.message.contains("not a regular file"),
            "{}",
            sym_info.message
        );
        let sym_install = execute_invocation(&install_inv, &transport);
        assert_eq!(sym_install.status, "error");
        fs::remove_file(swizzin_dir.join(".sonarr.lock")).unwrap();

        fs::create_dir_all(root.join("install/.sonarr.lock")).unwrap();
        let dir_info = execute_invocation(&custom_info, &transport);
        assert_eq!(dir_info.status, "error");
        assert!(
            dir_info.message.contains("not a regular file"),
            "{}",
            dir_info.message
        );
    }
}

#[test]
fn cli_update_channel_switch_gate_refuses_unconfirmed_switches_and_allows_confirmed() {
    let _env_guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempTestDir::new("cli-channel-switch-gate");
    let root = tmp.path();
    let root_str = root.to_string_lossy().into_owned();
    fs::create_dir_all(root.join("install")).unwrap();
    fs::write(root.join("install/.uptimekuma.lock"), "installed\n").unwrap();
    fs::write(root.join("install/.sonarr.lock"), "installed\n").unwrap();

    let db_dir = root.join("var/lib/aetherflow");
    fs::create_dir_all(&db_dir).unwrap();
    let db_path = db_dir.join("aetherflow.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        af_db::ensure_package_update_channels_schema(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE app_updates (
                package_name TEXT PRIMARY KEY,
                installed_version TEXT DEFAULT '',
                latest_version TEXT DEFAULT '',
                update_available INTEGER DEFAULT 0,
                update_url TEXT DEFAULT '',
                checked_at TEXT DEFAULT '',
                last_error TEXT DEFAULT '',
                source_key TEXT NOT NULL DEFAULT ''
            );",
        )
        .unwrap();

        // uptimekuma: installed=nightly (3.0.0-beta.4), selected=stable, stable latest=2.5.13, update_available=0.
        af_db::record_installed_package_channel_with_conn(&conn, "uptimekuma", "nightly", "admin")
            .unwrap();
        af_db::set_selected_package_channel_with_conn(&conn, "uptimekuma", "stable", "admin")
            .unwrap();
        conn.execute(
            "INSERT INTO app_updates (package_name, installed_version, latest_version, update_available, last_error, source_key)
             VALUES ('uptimekuma', '3.0.0-beta.4', '2.5.13', 0, '', 'github|louislam/uptime-kuma|stable')",
            [],
        )
        .unwrap();

        // sonarr: installed=stable, selected=nightly, update_available=0.
        af_db::record_installed_package_channel_with_conn(&conn, "sonarr", "stable", "admin")
            .unwrap();
        af_db::set_selected_package_channel_with_conn(&conn, "sonarr", "nightly", "admin").unwrap();
        conn.execute(
            "INSERT INTO app_updates (package_name, installed_version, latest_version, update_available, last_error, source_key)
             VALUES ('sonarr', '4.0.14', '4.0.13-develop.1', 0, '', 'github|Sonarr/Sonarr|nightly')",
            [],
        )
        .unwrap();
    }

    let transport = MockRunnerTransport::default();

    // 1. Refusal leaving Nightly (update_available=0 -> would downgrade 3.0.0-beta.4 -> 2.5.13).
    let inv_leave = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "package",
        "update",
        "uptimekuma",
    ])
    .unwrap();
    let res_leave = execute_invocation(&inv_leave, &transport);
    assert_eq!(res_leave.status, "error");
    assert_eq!(
        res_leave.message,
        "validation error: uptimekuma stays on its Nightly build until a newer Stable release is available (AetherFlow never downgrades). To return to Stable now, uninstall and install uptimekuma."
    );

    // 2. Refusal going to Nightly (update_available=0).
    let inv_to_nightly = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "package",
        "update",
        "sonarr",
    ])
    .unwrap();
    let res_to_nightly = execute_invocation(&inv_to_nightly, &transport);
    assert_eq!(res_to_nightly.status, "error");
    assert_eq!(
        res_to_nightly.message,
        "validation error: No Nightly build that can replace the installed Stable build of sonarr is available yet."
    );

    // 3. Explicit --channel mismatch against stored selection (both existing row and missing row).
    let inv_mismatch_existing = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "package",
        "update",
        "sonarr",
        "--channel",
        "stable",
    ])
    .unwrap();
    let res_mismatch_existing = execute_invocation(&inv_mismatch_existing, &transport);
    assert_eq!(res_mismatch_existing.status, "error");
    assert_eq!(
        res_mismatch_existing.message,
        "validation error: sonarr is set to the nightly update channel. Select stable for sonarr in Marketplace first; AetherFlow then checks whether a stable build can replace the installed stable build."
    );

    fs::write(root.join("install/.radarr.lock"), "installed\n").unwrap();
    let inv_mismatch_missing = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "package",
        "update",
        "radarr",
        "--channel",
        "nightly",
    ])
    .unwrap();
    let res_mismatch_missing = execute_invocation(&inv_mismatch_missing, &transport);
    assert_eq!(res_mismatch_missing.status, "error");
    assert_eq!(
        res_mismatch_missing.message,
        "validation error: radarr is set to the stable update channel. Select nightly for radarr in Marketplace first; AetherFlow then checks whether a nightly build can replace the installed stable build."
    );

    // 4. Non-empty last_error or mismatched source_key refuses channel switch even if update_available=1.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE app_updates SET latest_version = '3.0.0', update_available = 1, last_error = 'rate limit' WHERE package_name = 'uptimekuma'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE app_updates SET latest_version = '4.0.15-develop.1', update_available = 1, source_key = 'github|Sonarr/Sonarr|stable' WHERE package_name = 'sonarr'",
            [],
        )
        .unwrap();
    }
    assert_eq!(execute_invocation(&inv_leave, &transport).status, "error");
    assert_eq!(
        execute_invocation(&inv_to_nightly, &transport).status,
        "error"
    );

    // 5. Confirm both rows cleanly -> explicit --target-version mismatch is refused,
    //    while matching / omitted target succeeds with channel_switch=true!
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE app_updates SET latest_version = 'v3.0.0', update_available = 1, last_error = '', source_key = 'github|louislam/uptime-kuma|stable' WHERE package_name = 'uptimekuma'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE app_updates SET latest_version = '4.0.15-develop.1', update_available = 1, last_error = '', source_key = 'github|Sonarr/Sonarr|nightly' WHERE package_name = 'sonarr'",
            [],
        )
        .unwrap();
    }

    // 5a. Explicit --target-version differs from confirmed latest_version -> refused!
    let inv_bad_target = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "package",
        "update",
        "uptimekuma",
        "--target-version",
        "2.5.13",
    ])
    .unwrap();
    let res_bad_target = execute_invocation(&inv_bad_target, &transport);
    assert_eq!(res_bad_target.status, "error");
    assert!(
        res_bad_target.message.contains("2.5.13") && res_bad_target.message.contains("3.0.0"),
        "unexpected error: {}",
        res_bad_target.message
    );

    // 5b. Confirmed switch leaving Nightly succeeds (dry-run).
    let res_leave_ok = execute_invocation(&inv_leave, &transport);
    assert_eq!(res_leave_ok.status, "ok", "{}", res_leave_ok.message);
    let leave_req = &res_leave_ok.data.as_ref().unwrap()["request"];
    assert_eq!(leave_req["update_channel"], "stable");
    assert_eq!(leave_req["channel_switch"], true);
    assert_eq!(leave_req["expected_target_version"], "3.0.0");

    // 5c. Confirmed switch leaving Nightly with matching explicit --target-version v3.0.0 succeeds.
    let inv_leave_explicit_ok = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "package",
        "update",
        "uptimekuma",
        "--target-version",
        "v3.0.0",
    ])
    .unwrap();
    let res_leave_explicit_ok = execute_invocation(&inv_leave_explicit_ok, &transport);
    assert_eq!(
        res_leave_explicit_ok.status, "ok",
        "{}",
        res_leave_explicit_ok.message
    );

    // 5d. Confirmed switch going to Nightly succeeds (dry-run).
    let res_nightly_ok = execute_invocation(&inv_to_nightly, &transport);
    assert_eq!(res_nightly_ok.status, "ok", "{}", res_nightly_ok.message);
    let nightly_req = &res_nightly_ok.data.as_ref().unwrap()["request"];
    assert_eq!(nightly_req["update_channel"], "nightly");
    assert_eq!(nightly_req["channel_switch"], true);
    assert_eq!(nightly_req["expected_target_version"], "4.0.15-develop.1");

    // 6. Non-switch update (installed=stable, selected=stable) still behaves as before.
    let inv_nonswitch = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "package",
        "update",
        "radarr",
        "--target-version",
        "5.14.0.9383",
    ])
    .unwrap();
    let res_nonswitch = execute_invocation(&inv_nonswitch, &transport);
    assert_eq!(res_nonswitch.status, "ok", "{}", res_nonswitch.message);
    let nonswitch_req = &res_nonswitch.data.as_ref().unwrap()["request"];
    assert!(
        !nonswitch_req
            .get("channel_switch")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "non-switch update must not set channel_switch: {nonswitch_req}"
    );
    assert_eq!(nonswitch_req["expected_target_version"], "5.14.0.9383");
}
