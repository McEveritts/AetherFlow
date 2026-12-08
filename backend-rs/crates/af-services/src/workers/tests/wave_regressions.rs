use super::*;

#[tokio::test]
async fn test_github_package_with_git_checkout_uses_version_command_not_git_head() {
    let _env_guard = TEST_ENV_MUTEX.lock().await;
    let temp_dir = std::env::temp_dir().join(format!("af-test-gh-git-{}", uuid::Uuid::new_v4()));
    let opt_dir = temp_dir.join("opt/demo-gh");
    std::fs::create_dir_all(&opt_dir).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-b", "main"])
        .current_dir(&opt_dir)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(&opt_dir)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(&opt_dir)
        .status()
        .unwrap()
        .success());
    std::fs::write(opt_dir.join(".af-version"), "1.4.2").unwrap();
    assert!(std::process::Command::new("git")
        .args(["add", ".af-version"])
        .current_dir(&opt_dir)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(&opt_dir)
        .status()
        .unwrap()
        .success());

    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);
    let pkg = Package {
        name: "demo-gh".into(),
        update_source: "github".into(),
        version_command: vec!["printf".into(), "%s".into(), "1.4.2".into()],
        ..Default::default()
    };
    let res = probe_installed_package_version_strict(&pkg).await.unwrap();
    assert_eq!(res, "1.4.2");

    std::env::remove_var("AETHERFLOW_FS_ROOT");
    let _ = std::fs::remove_dir_all(&temp_dir);
}
