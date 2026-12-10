use super::*;
use std::cell::RefCell;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::process::{ExitStatus, Output};

fn output(status: i32, stdout: &str) -> std::io::Result<Output> {
    Ok(Output {
        status: ExitStatus::from_raw(status << 8),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    })
}

#[test]
fn transmission_stops_before_mutation_and_recovers_after_a_write_error() {
    for (state, stop, fail_write) in [
        ("active", 0, false),
        ("active", 0, true),
        ("active", 1, false),
        ("inactive", 0, false),
    ] {
        let commands = RefCell::new(Vec::new());
        let result = with_transmission_stopped(
            true,
            |args| {
                commands.borrow_mut().push(args[0].to_owned());
                match args[0] {
                    "show" => output(0, state),
                    "stop" => output(stop, ""),
                    "start" => output(0, ""),
                    cmd => panic!("unexpected command {cmd}"),
                }
            },
            || {
                commands.borrow_mut().push("write".into());
                anyhow::ensure!(!fail_write, "fixture write error");
                Ok(())
            },
        );
        assert_eq!(result.is_err(), stop != 0 || fail_write);
        let expected: &[_] = match (state, stop) {
            ("active", 0) => &["show", "stop", "write", "start"],
            ("active", _) => &["show", "stop"],
            _ => &["show", "write"],
        };
        assert_eq!(*commands.borrow(), expected);
    }
}

#[test]
fn silo_apply_host_config_mutates_port_preserves_env_and_rejects_compat_collisions() {
    const ISOLATION_ENV: &str = "AF_RUNNER_SILO_APPLY_TEST_ISOLATED";
    if std::env::var_os(ISOLATION_ENV).is_none() {
        let name = std::thread::current()
            .name()
            .expect("named test thread")
            .to_string();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(ISOLATION_ENV, "1")
            .status()
            .unwrap();
        assert!(status.success(), "isolated test failed: {name}");
        return;
    }

    let root = std::env::temp_dir().join(format!("af-apply-silo-{}", uuid::Uuid::new_v4()));
    let env_file = root.join("etc/silo/silo.env");
    fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    let initial = "SECRET_KEY=keep-secret-xyz\nJF_PORT=8097\nABS_PORT=13379\nPORT=8090\n";
    fs::write(&env_file, initial).unwrap();
    std::env::set_var("AETHERFLOW_CONFIG_ROOT", &root);

    let resp = apply_host_config(&af_models::RunnerBlueprintApplyRequest {
        app_name: "silo".to_string(),
        listen_port: 18090,
        lifecycle_job_id: String::new(),
    })
    .expect("silo PORT mutation should succeed");
    assert_eq!(
        resp.mutated_files,
        vec![env_file.to_string_lossy().to_string()]
    );
    let updated = fs::read_to_string(&env_file).unwrap();
    assert!(updated.contains("PORT=18090"), "updated={updated}");
    assert!(
        updated.contains("SECRET_KEY=keep-secret-xyz"),
        "updated={updated}"
    );
    assert!(updated.contains("JF_PORT=8097"), "updated={updated}");
    assert!(updated.contains("ABS_PORT=13379"), "updated={updated}");

    for (conflict_port, compat_key) in [(8097, "JF_PORT"), (13379, "ABS_PORT")] {
        let err = apply_host_config(&af_models::RunnerBlueprintApplyRequest {
            app_name: "silo".to_string(),
            listen_port: conflict_port,
            lifecycle_job_id: String::new(),
        })
        .expect_err("expected compat port conflict to fail");
        assert!(
            err.to_string().contains(compat_key),
            "expected {compat_key} conflict error, got: {err}"
        );
        assert_eq!(fs::read_to_string(&env_file).unwrap(), updated);
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gitea_pages_apply_host_config_mutates_addr_and_preserves_host_and_token() {
    const ISOLATION_ENV: &str = "AF_RUNNER_GITEA_PAGES_APPLY_TEST_ISOLATED";
    if std::env::var_os(ISOLATION_ENV).is_none() {
        let name = std::thread::current()
            .name()
            .expect("named test thread")
            .to_string();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(ISOLATION_ENV, "1")
            .status()
            .unwrap();
        assert!(status.success(), "isolated test failed: {name}");
        return;
    }

    let root = std::env::temp_dir().join(format!("af-apply-gitea-pages-{}", uuid::Uuid::new_v4()));
    let env_file = root.join("etc/gitea-pages/gitea-pages.env");
    fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    fs::write(
        &env_file,
        concat!(
            "GITEA_PAGES_SERVER=http://127.0.0.1:3002\n",
            "GITEA_PAGES_TOKEN=secret$0$1token\n",
            "GITEA_PAGES_BRANCH=gh-pages\n",
            "GITEA_PAGES_ADDR=127.0.0.1:3003\n",
        ),
    )
    .unwrap();
    std::env::set_var("AETHERFLOW_CONFIG_ROOT", &root);

    let resp = apply_host_config(&af_models::RunnerBlueprintApplyRequest {
        app_name: "gitea-pages".to_string(),
        listen_port: 13003,
        lifecycle_job_id: String::new(),
    })
    .expect("gitea-pages initial addr mutation should succeed");
    assert_eq!(
        resp.mutated_files,
        vec![env_file.to_string_lossy().to_string()]
    );
    let updated = fs::read_to_string(&env_file).unwrap();
    assert!(updated.contains("GITEA_PAGES_ADDR=127.0.0.1:13003\n"));
    assert!(updated.contains("GITEA_PAGES_TOKEN=secret$0$1token\n"));
    assert!(updated.contains("GITEA_PAGES_SERVER=http://127.0.0.1:3002\n"));
    assert!(updated.contains("GITEA_PAGES_BRANCH=gh-pages\n"));

    fs::write(
        &env_file,
        "GITEA_PAGES_TOKEN=secret$0$1token\nGITEA_PAGES_ADDR=[::1]:13003\n",
    )
    .unwrap();
    apply_host_config(&af_models::RunnerBlueprintApplyRequest {
        app_name: "gitea-pages".to_string(),
        listen_port: 13004,
        lifecycle_job_id: String::new(),
    })
    .expect("gitea-pages IPv6 addr mutation should succeed");
    let ipv6_updated = fs::read_to_string(&env_file).unwrap();
    assert!(ipv6_updated.contains("GITEA_PAGES_ADDR=[::1]:13004\n"));
    assert!(ipv6_updated.contains("GITEA_PAGES_TOKEN=secret$0$1token\n"));

    fs::write(
        &env_file,
        "GITEA_PAGES_TOKEN=secret$0$1token\nGITEA_PAGES_ADDR=:8000\n",
    )
    .unwrap();
    apply_host_config(&af_models::RunnerBlueprintApplyRequest {
        app_name: "gitea-pages".to_string(),
        listen_port: 13005,
        lifecycle_job_id: String::new(),
    })
    .expect("gitea-pages bare port addr mutation should default host to 127.0.0.1");
    let bare_updated = fs::read_to_string(&env_file).unwrap();
    assert!(bare_updated.contains("GITEA_PAGES_ADDR=127.0.0.1:13005\n"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mchub_apply_host_config_mutates_bind_and_preserves_operator_settings() {
    const ISOLATION_ENV: &str = "AF_RUNNER_MCHUB_APPLY_TEST_ISOLATED";
    if std::env::var_os(ISOLATION_ENV).is_none() {
        let name = std::thread::current()
            .name()
            .expect("named test thread")
            .to_string();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(ISOLATION_ENV, "1")
            .status()
            .unwrap();
        assert!(status.success(), "isolated test failed: {name}");
        return;
    }

    let root = std::env::temp_dir().join(format!("af-apply-mchub-{}", uuid::Uuid::new_v4()));
    let env_file = root.join("etc/mchub/mchub.env");
    fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    fs::write(
        &env_file,
        concat!(
            "MCHUB_BIND=127.0.0.1:8099\n",
            "MCHUB_PUBLIC_URL=https://mchub.example.test\n",
            "JELLYFIN_URL=http://127.0.0.1:8096\n",
            "JELLYFIN_API_KEY=secret$0$1key\n",
        ),
    )
    .unwrap();
    std::env::set_var("AETHERFLOW_CONFIG_ROOT", &root);

    let resp = apply_host_config(&af_models::RunnerBlueprintApplyRequest {
        app_name: "mchub".to_string(),
        listen_port: 18099,
        lifecycle_job_id: String::new(),
    })
    .expect("mchub bind mutation should succeed");
    assert_eq!(
        resp.mutated_files,
        vec![env_file.to_string_lossy().to_string()]
    );
    let updated = fs::read_to_string(&env_file).unwrap();
    assert!(updated.contains("MCHUB_BIND=127.0.0.1:18099\n"));
    assert!(updated.contains("MCHUB_PUBLIC_URL=https://mchub.example.test\n"));
    assert!(updated.contains("JELLYFIN_URL=http://127.0.0.1:8096\n"));
    assert!(updated.contains("JELLYFIN_API_KEY=secret$0$1key\n"));

    fs::write(
        &env_file,
        "JELLYFIN_API_KEY=secret$0$1key\nMCHUB_BIND=[::1]:18099\n",
    )
    .unwrap();
    apply_host_config(&af_models::RunnerBlueprintApplyRequest {
        app_name: "mchub".to_string(),
        listen_port: 18100,
        lifecycle_job_id: String::new(),
    })
    .expect("mchub IPv6 bind mutation should succeed");
    let ipv6_updated = fs::read_to_string(&env_file).unwrap();
    assert!(ipv6_updated.contains("MCHUB_BIND=[::1]:18100\n"));
    assert!(ipv6_updated.contains("JELLYFIN_API_KEY=secret$0$1key\n"));

    let _ = fs::remove_dir_all(&root);
}
