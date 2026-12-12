#![cfg(unix)]

use af_models::peer_managed::PEER_MANAGED_HEADER;
use af_models::transcode_apps::TranscodeAppId;
use af_release::{reconcile_peer_transcode_state_for_active_release, ReleaseConfig};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "af-cli-handoff-it-{label}-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn real_af_binary_executes_stage3_post_swap_reconcile_handoff_end_to_end() {
    let scratch = ScratchDir::new("real-bin");
    let root = &scratch.0;
    let cfg = ReleaseConfig::for_root(root);

    let release_dir = cfg.releases_dir.join("1700000900");
    fs::create_dir_all(release_dir.join("bin")).unwrap();

    // Install the real compiled `af` binary as the newly activated release's `bin/af`.
    let real_af_exe = PathBuf::from(env!("CARGO_BIN_EXE_af"));
    let target_af = release_dir.join("bin/af");
    fs::copy(&real_af_exe, &target_af).unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();

    fs::write(release_dir.join("bin/af-transcode"), b"af-transcode-bin").unwrap();
    fs::set_permissions(
        release_dir.join("bin/af-transcode"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(&release_dir, &cfg.current_link).unwrap();

    // Seed legacy transcode.env + managed Jellyfin & API drop-ins under the isolated root.
    let legacy_env = root.join("etc/aetherflow/transcode.env");
    fs::create_dir_all(legacy_env.parent().unwrap()).unwrap();
    fs::write(&legacy_env, "AF_TRANSCODE_WORKER_MAX_JOBS=9\n").unwrap();

    let jf_dir = cfg.systemd_units_dst.join("jellyfin.service.d");
    fs::create_dir_all(&jf_dir).unwrap();
    fs::write(
        jf_dir.join("20-aetherflow-transcode.conf"),
        format!(
            "{PEER_MANAGED_HEADER}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
        ),
    )
    .unwrap();

    let api_dir = cfg.systemd_units_dst.join("aetherflow-api.service.d");
    fs::create_dir_all(&api_dir).unwrap();
    fs::write(
        api_dir.join("20-aetherflow-transcode.conf"),
        format!(
            "{PEER_MANAGED_HEADER}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
        ),
    )
    .unwrap();

    // Invoke Stage 3 handoff: spawns the real `af` binary under `cfg.current_link`!
    let report = reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect("real af binary Stage 3 reconcile handoff must succeed");

    assert!(report.transcode_env_migrated);
    assert!(report.jellyfin_dropin_present);
    assert!(report.jellyfin_dropin_changed);
    assert!(report.api_dropin_changed);
    assert_eq!(report.enabled_apps, vec![TranscodeAppId::Jellyfin]);
    assert_eq!(report.changed_apps, vec![TranscodeAppId::Jellyfin]);
    assert_eq!(
        report.apps_needing_idle_restart(),
        vec![TranscodeAppId::Jellyfin]
    );

    // Verify artifacts reconciled by the child `af` process on disk.
    let new_env = root.join("etc/aetherflow-transcode/transcode.env");
    assert_eq!(
        fs::read_to_string(&new_env).unwrap(),
        "AF_TRANSCODE_WORKER_MAX_JOBS=9\n"
    );
    // Legacy file intentionally retained for rollback safety.
    assert_eq!(
        fs::read_to_string(&legacy_env).unwrap(),
        "AF_TRANSCODE_WORKER_MAX_JOBS=9\n"
    );
    let jf_env_text = fs::read_to_string(jf_dir.join("20-aetherflow-transcode.env")).unwrap();
    assert!(
        jf_env_text.contains("JELLYFIN_FFMPEG_OPT=--ffmpeg=/usr/lib/aetherflow/transcode/ffmpeg\n")
    );
    let api_conf_text = fs::read_to_string(api_dir.join("20-aetherflow-transcode.conf")).unwrap();
    assert!(api_conf_text.contains("SupplementaryGroups=af-transcode\n"));

    let log_text = fs::read_to_string(&cfg.log_file).unwrap();
    assert!(
        log_text
            .contains("Delegated post-swap peer transcode reconciliation to target release binary"),
        "expected handoff log line in deploy.log:\n{log_text}"
    );
    assert!(
        !log_text.contains("falling back"),
        "real af binary should not trigger fallback:\n{log_text}"
    );

    // Second handoff pass is idempotent and reports no changes.
    let report2 = reconcile_peer_transcode_state_for_active_release(&cfg).unwrap();
    assert!(!report2.any_changes());
    assert!(report2.jellyfin_dropin_present);
}
