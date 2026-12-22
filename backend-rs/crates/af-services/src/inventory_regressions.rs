use super::*;
use std::os::unix::fs::{symlink, PermissionsExt};

pub(super) fn isolated(name: &str) -> bool {
    if env::var("AF_INVENTORY_REGRESSION_CHILD").as_deref() == Ok(name) {
        return true;
    }
    assert!(std::process::Command::new(env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("AF_INVENTORY_REGRESSION_CHILD", name)
        .status()
        .unwrap()
        .success());
    false
}

pub(super) struct Fixture {
    pub root: PathBuf,
    pub catalog: PathBuf,
    pub automation: PathBuf,
    pub journal: PathBuf,
    pub calls: PathBuf,
}

impl Fixture {
    pub fn new() -> Self {
        let root = env::temp_dir().join(format!("af-inventory-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("install")).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        env::set_var("AETHERFLOW_FS_ROOT", &root);
        env::set_var("AETHERFLOW_RELEASE_ROOT", &root);
        env::set_var("AETHERFLOW_DISABLE_HOST_ENV_FILE", "1");
        let catalog = root.join("packages.json");
        let automation = root.join("automation.json");
        env::set_var("AETHERFLOW_PACKAGES_CONFIG", &catalog);
        env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &automation);
        fs::write(&automation, "{}").unwrap();
        let config = af_release::ReleaseConfig::for_root(&root);
        let journal = af_release::config::try_resolve_db_path(&config, None)
            .unwrap()
            .path;
        fs::create_dir_all(journal.parent().unwrap()).unwrap();
        for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
            env::set_var(key, &journal);
        }
        af_db::init_db().unwrap();
        crate::initialize_package_jobs(rusqlite::Connection::open(&journal).unwrap()).unwrap();
        let calls = root.join("calls");
        env::set_var("AF_STATUS_CALLS", &calls);
        env::set_var(
            "PATH",
            format!(
                "{}:{}",
                root.join("bin").display(),
                env::var("PATH").unwrap()
            ),
        );
        let fixture = Self {
            root,
            catalog,
            automation,
            journal,
            calls,
        };
        fixture.write_packages(&[Self::package("fixture", "systemd", "fixture-main")]);
        fixture.install("fixture");
        fixture.command("systemctl", "printf '%s\\n' \"$*\" >> \"$AF_STATUS_CALLS\"\ncase \"$1\" in show) printf 'ActiveState=active\\nSubState=running\\n';; is-active) echo active;; *) exit 92;; esac\n");
        fixture.command("pm2", "test \"$1\" = jlist || exit 92\nprintf '%s\\n' \"pm2 $*\" >> \"$AF_STATUS_CALLS\"\nprintf '[]'\n");
        fixture
    }

    pub fn package(name: &str, kind: &str, service: &str) -> serde_json::Value {
        serde_json::json!({
            "name": name, "label": name, "description": "disposable fixture",
            "lock_file": format!("/install/.{name}.lock"), "category": "test",
            "service_type": kind, "service_name": service
        })
    }

    pub fn write_packages(&self, packages: &[serde_json::Value]) {
        fs::write(&self.catalog, serde_json::to_vec(packages).unwrap()).unwrap();
    }

    pub fn install(&self, name: &str) {
        fs::write(self.root.join(format!("install/.{name}.lock")), "installed").unwrap();
    }

    pub fn command(&self, name: &str, body: &str) {
        let path = self.root.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn inventory_unknown_evidence_never_becomes_known_absence() {
    let name = "inventory_regressions::inventory_unknown_evidence_never_becomes_known_absence";
    if !isolated(name) {
        return;
    }
    let fixture = Fixture::new();
    let services = get_active_services().unwrap();
    assert_eq!(services.len(), 4);
    assert_eq!(services["fixture"].units, ["fixture-main"]);
    let mut collision = Fixture::package("second-fixture", "systemd", "second-unit");
    collision["label"] = serde_json::json!("fixture");
    fixture.install("second-fixture");
    fixture.write_packages(&[
        Fixture::package("fixture", "systemd", "fixture-main"),
        collision,
    ]);
    assert!(get_active_services()
        .unwrap_err()
        .to_string()
        .contains("duplicate service inventory label"));
    fs::write(&fixture.catalog, "{corrupt").unwrap();
    let error = get_active_services().unwrap_err();
    assert!(error.to_string().contains("expected"), "{error}");
    fixture.write_packages(&[Fixture::package("fixture", "systemd", "fixture-main")]);
    fs::set_permissions(&fixture.catalog, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        fs::read(&fixture.catalog).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(get_active_services()
        .unwrap_err()
        .to_string()
        .contains("cannot read catalog"));
    fs::set_permissions(&fixture.catalog, fs::Permissions::from_mode(0o600)).unwrap();
    let missing_catalog = fixture.root.join("missing.json");
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", &missing_catalog);
    assert!(get_active_services().is_err());
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", &fixture.catalog);
    fs::write(&fixture.automation, "not json").unwrap();
    assert!(get_active_services().is_err());
    fs::write(&fixture.automation, "{}").unwrap();
    let lock = fixture.root.join("install/.fixture.lock");
    fs::remove_file(&lock).unwrap();
    assert_eq!(get_active_services().unwrap().len(), 3);
    fs::create_dir(&lock).unwrap();
    assert!(get_active_services()
        .unwrap_err()
        .to_string()
        .contains("not a regular file"));
    fs::remove_dir(&lock).unwrap();
    symlink(fixture.root.join("missing-lock"), &lock).unwrap();
    assert!(get_active_services().is_err());
    fs::remove_file(&lock).unwrap();
    fixture.install("fixture");
    let install = fixture.root.join("install");
    fs::set_permissions(&install, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        fs::symlink_metadata(&lock).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    let inventory = get_active_services();
    fs::set_permissions(&install, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(inventory
        .unwrap_err()
        .to_string()
        .contains("cannot inspect installation lock"));
    assert_eq!(get_active_services().unwrap().len(), 4);
    println!("real catalog and lock corruption/permission/type failures return unknown; genuine absent lock yields three core services");
}

#[tokio::test(flavor = "current_thread")]
async fn stalled_fallback_controls_time_out_and_stop_without_reexecuting_actions() {
    let name = "inventory_regressions::stalled_fallback_controls_time_out_and_stop_without_reexecuting_actions";
    if !isolated(name) {
        return;
    }
    let fixture = Fixture::new();
    std::env::set_var("AETHERFLOW_RUNNER_SOCK", fixture.root.join("absent.sock"));
    fixture.command(
        "sudo",
        "printf '%s\\n' sudo >> \"$AF_STATUS_CALLS\"; exit 1\n",
    );
    for manager in ["systemd-unit", "pm2"] {
        fixture.command(
            if manager == "pm2" { "pm2" } else { "systemctl" },
            "printf '%s\\n' \"$*\" >> \"$AF_STATUS_CALLS\"; sleep 60\n",
        );
        let error = super::control_service_with_budget(
            "fixture-main",
            "restart",
            manager,
            Duration::from_millis(150),
        )
        .await
        .unwrap_err();
        assert!(super::is_service_control_timeout(&error), "{error:#}");
        let config = af_release::ReleaseConfig::for_root(&fixture.root);
        let lock = af_release::resolve_maintenance_lock_path_for_config(&config).unwrap();
        assert!(af_release::ReleaseLockGuard::acquire(&lock, Duration::from_secs(1)).is_ok());
    }
    // A sudo timeout is already an unconfirmed mutation: direct fallback must
    // not run a second restart after the budget has expired.
    fixture.command("sudo", "sleep 60\n");
    fixture.command("systemctl", "printf duplicated >> \"$AF_STATUS_CALLS\"\n");
    let error = super::control_service_with_budget(
        "fixture-main",
        "restart",
        "systemd-unit",
        Duration::from_millis(100),
    )
    .await
    .unwrap_err();
    assert!(super::is_service_control_timeout(&error));
    assert!(!fs::read_to_string(&fixture.calls)
        .unwrap()
        .contains("duplicated"));
}
