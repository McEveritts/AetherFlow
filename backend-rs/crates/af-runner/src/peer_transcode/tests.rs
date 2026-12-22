use super::*;
use crate::package_executor::PackageExecutorError;
use crate::{resolve_af_transcode_binary, ENV_TEST_MUTEX};
use std::collections::VecDeque;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedCall {
    program: String,
    args: Vec<String>,
}

type RuleHandler =
    Box<dyn Fn(&str, &[String]) -> Result<CommandOutput, PackageExecutorError> + Send + Sync>;

struct MockCommandRunner {
    calls: Mutex<Vec<RecordedCall>>,
    rules: Mutex<VecDeque<RuleHandler>>,
    default_active_worker: Mutex<bool>,
    default_silo_pid: Mutex<Option<u32>>,
}

impl MockCommandRunner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            rules: Mutex::new(VecDeque::new()),
            default_active_worker: Mutex::new(false),
            default_silo_pid: Mutex::new(None),
        })
    }

    fn set_worker_active(&self, active: bool) {
        *self.default_active_worker.lock().unwrap() = active;
    }

    fn push_rule<F>(&self, f: F)
    where
        F: Fn(&str, &[String]) -> Result<CommandOutput, PackageExecutorError>
            + Send
            + Sync
            + 'static,
    {
        self.rules.lock().unwrap().push_back(Box::new(f));
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }

    fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }
}

impl CommandRunner for MockCommandRunner {
    fn run_command<'a>(
        &'a self,
        program: &'a str,
        args: &'a [String],
        _env_vars: &'a [(String, String)],
        _cancel: &'a CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<CommandOutput, PackageExecutorError>>
                + Send
                + 'a,
        >,
    > {
        let program_owned = program.to_string();
        let args_owned = args.to_vec();
        Box::pin(async move {
            self.calls.lock().unwrap().push(RecordedCall {
                program: program_owned.clone(),
                args: args_owned.clone(),
            });
            let rule = self.rules.lock().unwrap().pop_front();
            if let Some(handler) = rule {
                return handler(&program_owned, &args_owned);
            }
            if program_owned == "systemctl"
                && args_owned
                    == vec![
                        "is-active".to_string(),
                        PEER_TRANSCODE_WORKER_UNIT.to_string(),
                    ]
            {
                let active = *self.default_active_worker.lock().unwrap();
                return Ok(CommandOutput {
                    exit_code: if active { 0 } else { 3 },
                    stdout: if active {
                        "active\n".to_string()
                    } else {
                        "inactive\n".to_string()
                    },
                    stderr: String::new(),
                });
            }
            if program_owned == "systemctl" && args_owned == jellyfin_main_pid_args() {
                return Ok(CommandOutput {
                    exit_code: 0,
                    stdout: format!("{FIXTURE_JELLYFIN_PID}\n"),
                    stderr: String::new(),
                });
            }
            if program_owned == "systemctl" && args_owned == silo_main_pid_args() {
                let pid = self.default_silo_pid.lock().unwrap().unwrap_or(0);
                return Ok(CommandOutput {
                    exit_code: 0,
                    stdout: format!("{pid}\n"),
                    stderr: String::new(),
                });
            }
            if program_owned == "systemctl"
                && args_owned == vec!["is-active".to_string(), SILO_SERVICE_UNIT.to_string()]
            {
                let active = self.default_silo_pid.lock().unwrap().is_some();
                return Ok(CommandOutput {
                    exit_code: if active { 0 } else { 3 },
                    stdout: if active {
                        "active\n".to_string()
                    } else {
                        "inactive\n".to_string()
                    },
                    stderr: String::new(),
                });
            }
            if program_owned == "systemctl"
                && args_owned
                    == vec![
                        "enable".to_string(),
                        "--now".to_string(),
                        PEER_TRANSCODE_WORKER_UNIT.to_string(),
                    ]
            {
                *self.default_active_worker.lock().unwrap() = true;
            }
            if program_owned == "systemctl"
                && args_owned
                    == vec![
                        "disable".to_string(),
                        "--now".to_string(),
                        PEER_TRANSCODE_WORKER_UNIT.to_string(),
                    ]
            {
                *self.default_active_worker.lock().unwrap() = false;
            }
            Ok(CommandOutput {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            })
        })
    }
}

const FIXTURE_JELLYFIN_PID: u32 = 4242;
const FIXTURE_JELLYFIN_UID: u32 = 108;
const FIXTURE_JELLYFIN_GID: u32 = 114;
const FIXTURE_SILO_UID: u32 = 109;
const FIXTURE_SILO_GID: u32 = 115;
const FIXTURE_TRANSCODE_GID: u32 = 65001;

fn silo_main_pid_args() -> Vec<String> {
    strings(&["show", "--property=MainPID", "--value", SILO_SERVICE_UNIT])
}

fn jellyfin_main_pid_args() -> Vec<String> {
    strings(&[
        "show",
        "--property=MainPID",
        "--value",
        JELLYFIN_SERVICE_UNIT,
    ])
}

fn jellyfin_shim_exec_call(fx: &TranscodeFixture) -> RecordedCall {
    RecordedCall {
        program: "setpriv".to_string(),
        args: vec![
            format!("--reuid={FIXTURE_JELLYFIN_UID}"),
            format!("--regid={FIXTURE_JELLYFIN_GID}"),
            "--init-groups".to_string(),
            "--reset-env".to_string(),
            "--".to_string(),
            fx.root
                .join("usr/lib/aetherflow/transcode/ffmpeg")
                .to_string_lossy()
                .into_owned(),
            "-version".to_string(),
        ],
    }
}

fn jellyfin_main_pid_call() -> RecordedCall {
    RecordedCall {
        program: "systemctl".to_string(),
        args: jellyfin_main_pid_args(),
    }
}

struct TranscodeFixture {
    root: PathBuf,
    source_bin: PathBuf,
    real_ffprobe: PathBuf,
    runner: Arc<MockCommandRunner>,
}

impl TranscodeFixture {
    fn new() -> Self {
        let root = env::temp_dir().join(format!("af-peer-transcode-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).expect("create fixture root");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).expect("chmod root");

        let bin_dir = root.join("opt/AetherFlow/current/bin");
        fs::create_dir_all(&bin_dir).expect("create release bin dir");
        let source_bin = bin_dir.join("af-transcode");
        fs::write(&source_bin, b"#!/bin/sh\necho af-transcode-fixture\n")
            .expect("write source bin");
        fs::set_permissions(&source_bin, fs::Permissions::from_mode(0o755))
            .expect("chmod source bin");

        let real_ffprobe_dir = root.join("usr/lib/jellyfin-ffmpeg");
        fs::create_dir_all(&real_ffprobe_dir).expect("create real ffprobe dir");
        let real_ffprobe = real_ffprobe_dir.join("ffprobe");
        fs::write(&real_ffprobe, b"#!/bin/sh\necho ffprobe-fixture\n").expect("write ffprobe");
        fs::set_permissions(&real_ffprobe, fs::Permissions::from_mode(0o755))
            .expect("chmod ffprobe");

        let fx = Self {
            root,
            source_bin,
            real_ffprobe,
            runner: MockCommandRunner::new(),
        };
        // Jellyfin as started with the AetherFlow drop-in on a stock Debian install.
        fx.set_jellyfin_process(
            &[
                "/usr/bin/jellyfin",
                "--webdir=/usr/share/jellyfin/web",
                "--ffmpeg=/usr/lib/aetherflow/transcode/ffmpeg",
            ],
            &["JELLYFIN_FFMPEG=/usr/lib/aetherflow/transcode/ffmpeg"],
        );
        fx
    }

    fn set_jellyfin_process(&self, args: &[&str], env: &[&str]) {
        let dir = self
            .root
            .join("proc")
            .join(FIXTURE_JELLYFIN_PID.to_string());
        fs::create_dir_all(&dir).expect("create fake proc dir");
        let join = |items: &[&str]| -> Vec<u8> {
            items.iter().flat_map(|i| i.bytes().chain([0])).collect()
        };
        fs::write(dir.join("cmdline"), join(args)).expect("write fake cmdline");
        fs::write(dir.join("environ"), join(env)).expect("write fake environ");
    }

    /// Manager with the shim already installed, as the API does before `EnableJellyfin`.
    async fn manager_with_shim(&self) -> PeerTranscodeManager {
        let mgr = self.manager();
        mgr.install_shim().await.expect("install shim");
        self.runner.clear_calls();
        mgr
    }

    fn config(&self) -> PeerTranscodePathsConfig {
        let mut cfg = PeerTranscodePathsConfig::isolated(&self.root);
        cfg.transcode_bin_override = Some(self.source_bin.clone());
        cfg.real_ffprobe_override = Some(self.real_ffprobe.clone());
        cfg.jellyfin_identity_override = Some((FIXTURE_JELLYFIN_UID, FIXTURE_JELLYFIN_GID));
        cfg.aetherflow_identity_override = Some((998, 998));
        cfg.transcode_group_gid_override = Some(FIXTURE_TRANSCODE_GID);
        cfg.jellyfin_verify_timeout = Duration::from_millis(300);
        cfg
    }

    fn manager(&self) -> PeerTranscodeManager {
        PeerTranscodeManager::new(self.config(), self.runner.clone()).expect("build manager")
    }

    fn create_dir(&self, canonical_abs: &str) -> PathBuf {
        let full = self.root.join(canonical_abs.trim_start_matches('/'));
        fs::create_dir_all(&full).expect("create dir");
        full
    }
}

impl Drop for TranscodeFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn encoding_xml_parser_extracts_valid_paths_and_rejects_traversal() {
    assert_eq!(
        parse_jellyfin_transcoding_temp_path(
            r#"<?xml version="1.0"?><EncodingOptions><TranscodingTempPath>/srv/jf/transcodes/</TranscodingTempPath></EncodingOptions>"#
        )
        .unwrap(),
        Some("/srv/jf/transcodes".to_string())
    );
    assert_eq!(
        parse_jellyfin_transcoding_temp_path(
            r#"<EncodingOptions><TranscodingTempPath /></EncodingOptions>"#
        )
        .unwrap(),
        None
    );
    assert_eq!(
        parse_jellyfin_transcoding_temp_path(
            r#"<EncodingOptions><TranscodingTempPath>   </TranscodingTempPath></EncodingOptions>"#
        )
        .unwrap(),
        None
    );
    assert_eq!(
        parse_jellyfin_transcoding_temp_path(
            r#"<EncodingOptions><!-- <TranscodingTempPath>/etc/shadow</TranscodingTempPath> --><TranscodingTempPath>/var/cache/jellyfin/custom</TranscodingTempPath></EncodingOptions>"#
        )
        .unwrap(),
        Some("/var/cache/jellyfin/custom".to_string())
    );
    assert_eq!(
        parse_jellyfin_transcoding_temp_path(r#"<EncodingOptions></EncodingOptions>"#).unwrap(),
        None
    );

    // Traversal, relative paths, and forbidden system paths must be rejected.
    for bad_xml in [
        r#"<EncodingOptions><TranscodingTempPath>/var/cache/jellyfin/../etc</TranscodingTempPath></EncodingOptions>"#,
        r#"<EncodingOptions><TranscodingTempPath>relative/transcodes</TranscodingTempPath></EncodingOptions>"#,
        r#"<EncodingOptions><TranscodingTempPath>/etc/jellyfin</TranscodingTempPath></EncodingOptions>"#,
        r#"<EncodingOptions><TranscodingTempPath>/run/aetherflow</TranscodingTempPath></EncodingOptions>"#,
        r#"<EncodingOptions><TranscodingTempPath>/var/cache/jellyfin/transcodes"#,
    ] {
        assert!(
            parse_jellyfin_transcoding_temp_path(bad_xml)
                .unwrap_err()
                .is_invalid_input(),
            "expected invalid input for {bad_xml}"
        );
    }
}

#[tokio::test]
async fn resolve_af_transcode_binary_verifies_regular_executable_non_world_writable() {
    let _env_guard = ENV_TEST_MUTEX.lock().await;
    let fx = TranscodeFixture::new();

    // Valid regular executable binary via AETHERFLOW_TRANSCODE_BIN
    env::set_var("AETHERFLOW_TRANSCODE_BIN", &fx.source_bin);
    assert_eq!(resolve_af_transcode_binary(), Some(fx.source_bin.clone()));

    // Reject symlink
    let sym = fx.root.join("sym-transcode");
    symlink(&fx.source_bin, &sym).unwrap();
    assert!(validate_transcode_binary_file(&sym)
        .unwrap_err()
        .is_invalid_input());
    env::set_var("AETHERFLOW_TRANSCODE_BIN", &sym);
    assert_ne!(
        resolve_af_transcode_binary().as_deref(),
        Some(sym.as_path())
    );

    // Reject non-executable file
    let non_exec = fx.root.join("non-exec-transcode");
    fs::write(&non_exec, b"#!/bin/sh\n").unwrap();
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(validate_transcode_binary_file(&non_exec)
        .unwrap_err()
        .is_invalid_input());

    // Reject world-writable executable file
    let world_writable = fx.root.join("ww-transcode");
    fs::write(&world_writable, b"#!/bin/sh\n").unwrap();
    fs::set_permissions(&world_writable, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(validate_transcode_binary_file(&world_writable)
        .unwrap_err()
        .is_invalid_input());

    env::remove_var("AETHERFLOW_TRANSCODE_BIN");
}

#[tokio::test]
async fn install_shim_copies_atomically_creates_ffprobe_symlink_and_refuses_symlinks() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    let report = mgr.install_shim().await.unwrap();
    assert!(report.changed);
    let installed_ffmpeg = fx.root.join("usr/lib/aetherflow/transcode/ffmpeg");
    let installed_ffprobe = fx.root.join("usr/lib/aetherflow/transcode/ffprobe");
    assert_eq!(
        fs::read(&installed_ffmpeg).unwrap(),
        fs::read(&fx.source_bin).unwrap()
    );
    assert_eq!(
        fs::symlink_metadata(&installed_ffmpeg)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    assert!(fs::symlink_metadata(&installed_ffprobe)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_link(&installed_ffprobe).unwrap(), fx.real_ffprobe);

    // Idempotent second call reports changed=false.
    let second = mgr.install_shim().await.unwrap();
    assert!(!second.changed);

    // Inspect reports shim_installed = true.
    let inspected = mgr.inspect_jellyfin_paths().await.unwrap();
    assert!(inspected.shim_installed);

    // Refuses to replace a symlink at `<shim_dir>/ffmpeg`.
    fs::remove_file(&installed_ffmpeg).unwrap();
    symlink(&fx.real_ffprobe, &installed_ffmpeg).unwrap();
    let err = mgr.install_shim().await.unwrap_err();
    assert!(err.is_conflict(), "expected Conflict, got {err:?}");
    assert!(fs::symlink_metadata(&installed_ffmpeg)
        .unwrap()
        .file_type()
        .is_symlink());

    // Refuses to overwrite a non-symlink unmanaged file at `<shim_dir>/ffprobe`.
    fs::remove_file(&installed_ffmpeg).unwrap();
    fs::remove_file(&installed_ffprobe).unwrap();
    fs::write(&installed_ffprobe, b"unmanaged").unwrap();
    let err = mgr.install_shim().await.unwrap_err();
    assert!(
        err.is_unmanaged_file(),
        "expected UnmanagedFile, got {err:?}"
    );
    assert_eq!(fs::read(&installed_ffprobe).unwrap(), b"unmanaged");
}

#[tokio::test]
async fn ensure_dispatcher_dir_creates_0750_dir_tmpfiles_and_api_dropin_without_aetherflow_group() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    let report = mgr.ensure_dispatcher_dir().await.unwrap();
    assert!(report.changed);

    let run_dir = fx.root.join("run/aetherflow-transcode");
    assert!(run_dir.is_dir());
    assert_eq!(
        fs::metadata(&run_dir).unwrap().permissions().mode() & 0o777,
        0o750
    );

    let tmpfiles = fs::read_to_string(fx.root.join("etc/tmpfiles.d/aetherflow-transcode.conf"))
        .expect("read tmpfiles.d conf");
    assert!(tmpfiles.starts_with(PEER_MANAGED_HEADER));
    assert!(tmpfiles.contains("d /run/aetherflow-transcode 0750 aetherflow af-transcode -"));

    let api_dropin = fs::read_to_string(
        fx.root
            .join("etc/systemd/system/aetherflow-api.service.d/20-aetherflow-transcode.conf"),
    )
    .expect("read api drop-in");
    assert!(api_dropin.starts_with(PEER_MANAGED_HEADER));
    assert!(api_dropin.contains("SupplementaryGroups=af-transcode\n"));
    assert!(!api_dropin.contains("SupplementaryGroups=jellyfin"));
    assert!(api_dropin
        .contains("ReadWritePaths=-/run/aetherflow-transcode -/run/aetherflow-transcode-worker\n"));
    assert!(!api_dropin.contains("SupplementaryGroups=aetherflow"));
    assert!(!api_dropin.contains("aetherflow "));

    assert!(fx
        .runner
        .calls()
        .iter()
        .any(|c| c.program == "systemctl" && c.args == vec!["daemon-reload".to_string()]));

    // Idempotent second call
    fx.runner.clear_calls();
    let second = mgr.ensure_dispatcher_dir().await.unwrap();
    assert!(!second.changed);
    assert!(fx.runner.calls().is_empty());

    // Refuses to overwrite unmanaged tmpfiles.d file
    fs::write(
        fx.root.join("etc/tmpfiles.d/aetherflow-transcode.conf"),
        "d /run/aetherflow-transcode 0755 root root -\n",
    )
    .unwrap();
    let err = mgr.ensure_dispatcher_dir().await.unwrap_err();
    assert!(
        err.is_unmanaged_file(),
        "expected UnmanagedFile, got {err:?}"
    );
}

#[tokio::test]
async fn enable_and_disable_jellyfin_preserves_sandbox_dropins_and_protects_unmanaged_files() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager_with_shim().await;

    // Pre-create Jellyfin sandbox drop-ins that MUST NEVER be touched.
    let dropin_dir = fx.create_dir("/etc/systemd/system/jellyfin.service.d");
    let sandbox_10 = dropin_dir.join("10-aetherflow-sandbox.conf");
    let sandbox_legacy = dropin_dir.join("aetherflow-sandbox.conf");
    let sandbox_10_content = "[Service]\nNoNewPrivileges=yes\nProtectSystem=strict\n";
    let sandbox_legacy_content = "[Service]\nPrivateTmp=yes\n";
    fs::write(&sandbox_10, sandbox_10_content).unwrap();
    fs::write(&sandbox_legacy, sandbox_legacy_content).unwrap();

    // Enable Jellyfin transcoding
    let report = mgr.enable_jellyfin().await.unwrap();
    assert!(report.changed);

    let tmp_dir = fx.root.join("var/cache/jellyfin/af-tmp");
    assert!(tmp_dir.is_dir());
    assert_eq!(
        fs::metadata(&tmp_dir).unwrap().permissions().mode() & 0o777,
        0o750
    );

    let transcode_dropin = dropin_dir.join(JELLYFIN_TRANSCODE_DROPIN_NAME);
    let dropin_text = fs::read_to_string(&transcode_dropin).unwrap();
    assert!(dropin_text.starts_with(PEER_MANAGED_HEADER));
    assert!(dropin_text.contains("SupplementaryGroups=af-transcode\n"));
    assert!(
        dropin_text.contains("Environment=JELLYFIN_FFMPEG=/usr/lib/aetherflow/transcode/ffmpeg\n")
    );
    assert!(dropin_text.contains("Environment=TMPDIR=/var/cache/jellyfin/af-tmp\n"));

    // Sandbox drop-ins remain byte-for-byte intact.
    assert_eq!(fs::read_to_string(&sandbox_10).unwrap(), sandbox_10_content);
    assert_eq!(
        fs::read_to_string(&sandbox_legacy).unwrap(),
        sandbox_legacy_content
    );

    // The env file loaded after /etc/default/jellyfin replaces the stock --ffmpeg option.
    let ffmpeg_env = dropin_dir.join(JELLYFIN_FFMPEG_ENV_NAME);
    let ffmpeg_env_text = fs::read_to_string(&ffmpeg_env).unwrap();
    assert!(ffmpeg_env_text.starts_with(PEER_MANAGED_HEADER));
    assert!(ffmpeg_env_text
        .contains("\nJELLYFIN_FFMPEG_OPT=--ffmpeg=/usr/lib/aetherflow/transcode/ffmpeg\n"));
    let transcode_env_line = "EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n";
    let ffmpeg_env_line = format!(
        "EnvironmentFile=-/etc/systemd/system/jellyfin.service.d/{JELLYFIN_FFMPEG_ENV_NAME}\n"
    );
    let ffmpeg_env_pos = dropin_text
        .find(&ffmpeg_env_line)
        .expect("ffmpeg env file line");
    assert!(dropin_text.find(transcode_env_line).unwrap() < ffmpeg_env_pos);

    let calls = fx.runner.calls();
    assert_eq!(
        calls,
        vec![
            jellyfin_shim_exec_call(&fx),
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["daemon-reload".to_string()],
            },
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["restart".to_string(), "jellyfin.service".to_string()],
            },
            jellyfin_main_pid_call(),
        ]
    );

    // Inspect reports the drop-in, the running ffmpeg, and a runnable shim.
    let inspected = mgr.inspect_jellyfin_paths().await.unwrap();
    assert!(inspected.dropin_enabled);
    assert_eq!(
        inspected.jellyfin_running_ffmpeg.as_deref(),
        Some("/usr/lib/aetherflow/transcode/ffmpeg")
    );
    assert_eq!(inspected.shim_access_issue, None);

    // Disable removes managed drop-in, reloads, restarts, and preserves sandbox drop-ins.
    fx.runner.clear_calls();
    let disabled = mgr.disable_jellyfin().await.unwrap();
    assert!(disabled.changed);
    assert!(!transcode_dropin.exists());
    assert!(!ffmpeg_env.exists());
    assert_eq!(fs::read_to_string(&sandbox_10).unwrap(), sandbox_10_content);
    assert_eq!(
        fs::read_to_string(&sandbox_legacy).unwrap(),
        sandbox_legacy_content
    );
    assert_eq!(
        fx.runner.calls(),
        vec![
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["daemon-reload".to_string()],
            },
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["restart".to_string(), "jellyfin.service".to_string()],
            },
        ]
    );

    // Idempotent second disable does nothing.
    fx.runner.clear_calls();
    assert!(!mgr.disable_jellyfin().await.unwrap().changed);
    assert!(fx.runner.calls().is_empty());

    // Unmanaged 20-aetherflow-transcode.conf is refused on both enable and disable.
    fs::write(
        &transcode_dropin,
        "[Service]\nEnvironment=JELLYFIN_FFMPEG=/custom/ffmpeg\n",
    )
    .unwrap();
    assert!(mgr.enable_jellyfin().await.unwrap_err().is_unmanaged_file());
    assert!(mgr
        .disable_jellyfin()
        .await
        .unwrap_err()
        .is_unmanaged_file());
    assert!(transcode_dropin.exists());
}

#[tokio::test]
async fn transcode_exports_are_isolated_from_media_exports_and_reject_root_uid_gid() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    fx.create_dir("/var/cache/jellyfin/transcodes");
    fx.create_dir("/var/cache/jellyfin/af-tmp");
    let exports_dir = fx.create_dir("/etc/exports.d");
    let media_exports = exports_dir.join("aetherflow-peer-media-2.exports");
    let media_content = format!(
        "{PEER_MANAGED_HEADER}\n/srv/media/movies 10.231.0.2(ro,root_squash,secure,no_subtree_check)\n"
    );
    fs::write(&media_exports, &media_content).unwrap();

    // Reject uid == 0 or gid == 0
    assert!(mgr
        .export_transcode_dirs(
            "media-2",
            "10.231.0.2",
            0,
            114,
            &["/var/cache/jellyfin/transcodes".to_string()],
        )
        .await
        .unwrap_err()
        .is_invalid_input());
    assert!(mgr
        .export_transcode_dirs(
            "media-2",
            "10.231.0.2",
            108,
            0,
            &["/var/cache/jellyfin/transcodes".to_string()],
        )
        .await
        .unwrap_err()
        .is_invalid_input());

    // Reject tunnel_ip outside configured CIDR
    assert!(mgr
        .export_transcode_dirs(
            "media-2",
            "192.168.1.50",
            108,
            114,
            &["/var/cache/jellyfin/transcodes".to_string()],
        )
        .await
        .unwrap_err()
        .is_invalid_input());

    // Reject forbidden paths and traversal
    for bad_path in [
        "/etc/jellyfin",
        "/var/cache/jellyfin/../etc",
        "/mnt/af-peers/x/y",
        "/",
    ] {
        assert!(
            mgr.export_transcode_dirs("media-2", "10.231.0.2", 108, 114, &[bad_path.to_string()])
                .await
                .unwrap_err()
                .is_invalid_input(),
            "expected InvalidInput for {bad_path}"
        );
    }

    // Valid export writes separate `-transcode.exports` file
    let report = mgr
        .export_transcode_dirs(
            "media-2",
            "10.231.0.2",
            108,
            114,
            &[
                "/var/cache/jellyfin/transcodes".to_string(),
                "/var/cache/jellyfin/af-tmp".to_string(),
            ],
        )
        .await
        .unwrap();
    assert!(report.changed);

    let transcode_exports = exports_dir.join("aetherflow-peer-media-2-transcode.exports");
    let text = fs::read_to_string(&transcode_exports).unwrap();
    assert!(text.starts_with(PEER_MANAGED_HEADER));
    assert!(text.contains(
        "/var/cache/jellyfin/af-tmp 10.231.0.2(rw,all_squash,anonuid=108,anongid=114,secure,no_subtree_check)\n"
    ));
    assert!(text.contains(
        "/var/cache/jellyfin/transcodes 10.231.0.2(rw,all_squash,anonuid=108,anongid=114,secure,no_subtree_check)\n"
    ));
    assert_eq!(fs::read_to_string(&media_exports).unwrap(), media_content);
    assert_eq!(
        fx.runner.calls(),
        vec![RecordedCall {
            program: "exportfs".to_string(),
            args: vec!["-ra".to_string()],
        }]
    );

    // Removing transcode exports leaves P7 media exports completely untouched!
    fx.runner.clear_calls();
    let removed = mgr.remove_transcode_exports("media-2").await.unwrap();
    assert!(removed.changed);
    assert!(!transcode_exports.exists());
    assert_eq!(fs::read_to_string(&media_exports).unwrap(), media_content);
    assert_eq!(
        fx.runner.calls(),
        vec![RecordedCall {
            program: "exportfs".to_string(),
            args: vec!["-ra".to_string()],
        }]
    );

    // Rollback on exportfs failure
    fx.runner.push_rule(|prog, _| {
        assert_eq!(prog, "exportfs");
        Ok(CommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "exportfs simulated failure".to_string(),
        })
    });
    let err = mgr
        .export_transcode_dirs(
            "media-2",
            "10.231.0.2",
            108,
            114,
            &["/var/cache/jellyfin/transcodes".to_string()],
        )
        .await
        .unwrap_err();
    assert!(matches!(err, PeerTranscodeError::Runtime(_)));
    assert!(
        !transcode_exports.exists(),
        "failed exportfs must roll back new file"
    );
}

#[tokio::test]
async fn mount_and_remove_transcode_dirs_orders_nested_mounts_and_protects_unmanaged_units() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    let paths = vec![
        "/var/cache/jellyfin/transcodes".to_string(),
        "/var/cache/jellyfin".to_string(),
        "/var/cache/jellyfin/af-tmp".to_string(),
    ];

    let report = mgr
        .mount_transcode_dirs("seedbox-1", "10.231.0.1", &paths)
        .await
        .unwrap();
    assert!(report.changed);

    // Parent path must be mounted before child paths.
    let expected_units = vec![
        "var-cache-jellyfin.mount".to_string(),
        r"var-cache-jellyfin-af\x2dtmp.mount".to_string(),
        "var-cache-jellyfin-transcodes.mount".to_string(),
    ];
    assert_eq!(report.units, expected_units);

    let af_tmp_unit = fs::read_to_string(
        fx.root
            .join("etc/systemd/system")
            .join(r"var-cache-jellyfin-af\x2dtmp.mount"),
    )
    .unwrap();
    assert!(af_tmp_unit.starts_with(PEER_MANAGED_HEADER));
    assert!(af_tmp_unit.contains("Requires=wg-quick@afpeer0.service\n"));
    assert!(af_tmp_unit.contains("After=wg-quick@afpeer0.service\n"));
    assert!(af_tmp_unit.contains("What=10.231.0.1:/var/cache/jellyfin/af-tmp\n"));
    assert!(af_tmp_unit.contains("Where=/var/cache/jellyfin/af-tmp\n"));
    assert!(af_tmp_unit.contains("Type=nfs4\n"));
    assert!(
        af_tmp_unit.contains("Options=vers=4.2,soft,timeo=100,retrans=2,rw,_netdev,nosuid,nodev")
    );

    let mount_calls = fx.runner.calls();
    assert_eq!(
        mount_calls,
        vec![
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["daemon-reload".to_string()],
            },
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["start".to_string(), "var-cache-jellyfin.mount".to_string()],
            },
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec![
                    "start".to_string(),
                    r"var-cache-jellyfin-af\x2dtmp.mount".to_string(),
                ],
            },
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec![
                    "start".to_string(),
                    "var-cache-jellyfin-transcodes.mount".to_string(),
                ],
            },
        ]
    );

    // Unmount must stop child units BEFORE parent unit.
    fx.runner.clear_calls();
    let removed = mgr
        .remove_transcode_mounts("seedbox-1", &paths)
        .await
        .unwrap();
    assert!(removed.changed);
    assert_eq!(
        fx.runner.calls(),
        vec![
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec![
                    "stop".to_string(),
                    "var-cache-jellyfin-transcodes.mount".to_string(),
                ],
            },
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec![
                    "stop".to_string(),
                    r"var-cache-jellyfin-af\x2dtmp.mount".to_string(),
                ],
            },
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["stop".to_string(), "var-cache-jellyfin.mount".to_string()],
            },
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["daemon-reload".to_string()],
            },
        ]
    );

    // Unmanaged existing unit is refused on both mount and remove.
    let unmanaged_unit = fx
        .root
        .join("etc/systemd/system/var-cache-jellyfin-transcodes.mount");
    fs::write(&unmanaged_unit, "[Unit]\nDescription=Admin Manual Mount\n").unwrap();
    assert!(mgr
        .mount_transcode_dirs(
            "seedbox-1",
            "10.231.0.1",
            &["/var/cache/jellyfin/transcodes".to_string()],
        )
        .await
        .unwrap_err()
        .is_unmanaged_file());
    assert!(mgr
        .remove_transcode_mounts("seedbox-1", &["/var/cache/jellyfin/transcodes".to_string()],)
        .await
        .unwrap_err()
        .is_unmanaged_file());
    assert!(unmanaged_unit.exists());
}

#[tokio::test]
async fn bind_media_and_remove_bind_media_enforce_validation_and_managed_headers() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();
    fx.create_dir("/srv/media/movies");

    // Reject forbidden paths, traversal, symlink source, and identical paths.
    assert!(mgr
        .bind_media("/etc/ssh", "/mnt/af-peers/media-2/movies", false)
        .await
        .unwrap_err()
        .is_invalid_input());
    assert!(mgr
        .bind_media("/srv/media/movies", "/etc/movies", false)
        .await
        .unwrap_err()
        .is_invalid_input());
    assert!(mgr
        .bind_media("/srv/media/../etc", "/mnt/af-peers/media-2/movies", false)
        .await
        .unwrap_err()
        .is_invalid_input());
    assert!(mgr
        .bind_media("/srv/media/movies", "/srv/media/movies", false)
        .await
        .unwrap_err()
        .is_invalid_input());
    assert!(mgr
        .bind_media("/srv/media/movies", "/mnt/af-peers", false)
        .await
        .unwrap_err()
        .is_invalid_input());

    let sym_src = fx.root.join("srv/media/sym");
    symlink(fx.root.join("srv/media/movies"), &sym_src).unwrap();
    assert!(mgr
        .bind_media("/srv/media/sym", "/mnt/af-peers/media-2/movies", false)
        .await
        .unwrap_err()
        .is_invalid_input());

    // Valid read-only bind mount
    let report = mgr
        .bind_media("/srv/media/movies", "/mnt/af-peers/media-2/movies", false)
        .await
        .unwrap();
    assert!(report.changed);
    let unit_name = r"mnt-af\x2dpeers-media\x2d2-movies.mount";
    assert_eq!(report.units, vec![unit_name.to_string()]);

    let unit_disk = fx.root.join("etc/systemd/system").join(unit_name);
    let unit_text = fs::read_to_string(&unit_disk).unwrap();
    assert!(unit_text.starts_with(PEER_MANAGED_HEADER));
    assert!(unit_text.contains("What=/srv/media/movies\n"));
    assert!(unit_text.contains("Where=/mnt/af-peers/media-2/movies\n"));
    assert!(unit_text.contains("Type=none\n"));
    assert!(unit_text.contains("Options=bind,ro,nosuid,nodev\n"));

    // Update to read-write
    let rw_report = mgr
        .bind_media("/srv/media/movies", "/mnt/af-peers/media-2/movies", true)
        .await
        .unwrap();
    assert!(rw_report.changed);
    let rw_text = fs::read_to_string(&unit_disk).unwrap();
    assert!(rw_text.contains("Options=bind,rw,nosuid,nodev\n"));

    // RemoveBindMedia stops, removes unit, and reloads systemd
    fx.runner.clear_calls();
    let removed = mgr
        .remove_bind_media("/mnt/af-peers/media-2/movies")
        .await
        .unwrap();
    assert!(removed.changed);
    assert!(!unit_disk.exists());
    assert_eq!(
        fx.runner.calls(),
        vec![
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["stop".to_string(), unit_name.to_string()],
            },
            RecordedCall {
                program: "systemctl".to_string(),
                args: vec!["daemon-reload".to_string()],
            },
        ]
    );

    // Unmanaged bind unit is refused
    fs::write(&unit_disk, "[Mount]\nWhat=/other\n").unwrap();
    assert!(mgr
        .bind_media("/srv/media/movies", "/mnt/af-peers/media-2/movies", false)
        .await
        .unwrap_err()
        .is_unmanaged_file());
    assert!(mgr
        .remove_bind_media("/mnt/af-peers/media-2/movies")
        .await
        .unwrap_err()
        .is_unmanaged_file());
    assert!(unit_disk.exists());
}

#[tokio::test]
async fn rollbacks_unmanaged_exports_api_dropin_and_lock_contention() {
    let fx = TranscodeFixture::new();
    let mut cfg = fx.config();
    cfg.lock_timeout = Duration::from_millis(120);
    let mgr = PeerTranscodeManager::new(cfg, fx.runner.clone()).unwrap();

    // 1. Unmanaged API drop-in is refused by both EnsureDispatcherDir and InstallWorkerUnit.
    let api_dropin_dir = fx.create_dir("/etc/systemd/system/aetherflow-api.service.d");
    let api_dropin = api_dropin_dir.join(API_TRANSCODE_DROPIN_NAME);
    fs::write(&api_dropin, "[Service]\nSupplementaryGroups=custom\n").unwrap();
    assert!(mgr
        .ensure_dispatcher_dir()
        .await
        .unwrap_err()
        .is_unmanaged_file());
    assert!(mgr
        .install_worker_unit()
        .await
        .unwrap_err()
        .is_unmanaged_file());
    fs::remove_file(&api_dropin).unwrap();

    // 2. Unmanaged transcode exports file is refused on export and remove.
    fx.create_dir("/var/cache/jellyfin/transcodes");
    let exports_dir = fx.create_dir("/etc/exports.d");
    let unmanaged_export = exports_dir.join("aetherflow-peer-media-3-transcode.exports");
    fs::write(&unmanaged_export, "/srv/custom 10.231.0.3(rw)\n").unwrap();
    assert!(mgr
        .export_transcode_dirs(
            "media-3",
            "10.231.0.3",
            108,
            114,
            &["/var/cache/jellyfin/transcodes".to_string()],
        )
        .await
        .unwrap_err()
        .is_unmanaged_file());
    assert!(mgr
        .remove_transcode_exports("media-3")
        .await
        .unwrap_err()
        .is_unmanaged_file());
    fs::remove_file(&unmanaged_export).unwrap();

    // 3. Rollback on EnableJellyfin restart failure restores absence of drop-in.
    mgr.install_shim().await.unwrap();
    fx.runner.push_rule(|prog, _| {
        assert_eq!(prog, "setpriv");
        Ok(CommandOutput {
            exit_code: 0,
            stdout: "ffmpeg version 7.1\n".to_string(),
            stderr: String::new(),
        })
    });
    fx.runner.push_rule(|_, _| {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    });
    fx.runner.push_rule(|prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(
            args,
            &["restart".to_string(), "jellyfin.service".to_string()]
        );
        Ok(CommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "jellyfin restart failed".to_string(),
        })
    });
    assert!(matches!(
        mgr.enable_jellyfin().await.unwrap_err(),
        PeerTranscodeError::Runtime(_)
    ));
    assert!(!fx
        .root
        .join("etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.conf")
        .exists());
    assert!(!fx
        .root
        .join("etc/systemd/system/jellyfin.service.d")
        .join(JELLYFIN_FFMPEG_ENV_NAME)
        .exists());

    // 4. Rollback on InstallWorkerUnit enable failure removes both worker unit and new API drop-in.
    fx.runner.push_rule(|_, _| {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    });
    fx.runner.push_rule(|_, _| {
        Ok(CommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "worker enable failed".to_string(),
        })
    });
    assert!(matches!(
        mgr.install_worker_unit().await.unwrap_err(),
        PeerTranscodeError::Runtime(_)
    ));
    assert!(!fx
        .root
        .join("etc/systemd/system/af-transcode-worker.service")
        .exists());
    assert!(!api_dropin.exists());

    // 5. Rollback on MountTranscodeDirs stops already-started unit and removes newly written units.
    fx.runner.clear_calls();
    fx.runner.push_rule(|_, _| {
        // daemon-reload ok
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    });
    fx.runner.push_rule(|_, _| {
        // start 1st unit ok
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    });
    fx.runner.push_rule(|_, _| {
        // start 2nd unit fails
        Ok(CommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "mount failed".to_string(),
        })
    });
    assert!(matches!(
        mgr.mount_transcode_dirs(
            "seedbox-1",
            "10.231.0.1",
            &[
                "/var/cache/jellyfin".to_string(),
                "/var/cache/jellyfin/transcodes".to_string(),
            ],
        )
        .await
        .unwrap_err(),
        PeerTranscodeError::Runtime(_)
    ));
    assert!(fx.runner.calls().iter().any(|c| c.program == "systemctl"
        && c.args == vec!["stop".to_string(), "var-cache-jellyfin.mount".to_string()]));
    assert!(!fx
        .root
        .join("etc/systemd/system/var-cache-jellyfin.mount")
        .exists());
    assert!(!fx
        .root
        .join("etc/systemd/system/var-cache-jellyfin-transcodes.mount")
        .exists());

    // 6. Lock contention returns typed PeerTranscodeError::Busy.
    let (_mem_guard, _file_guard) = mgr.acquire_transcode_write_locks(true).await.unwrap();
    let busy = mgr.ensure_dispatcher_dir().await.unwrap_err();
    assert!(busy.is_busy(), "expected Busy, got {busy:?}");
    assert_eq!(busy.error_code(), "busy");
    assert_eq!(busy.http_status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn schedule_api_restart_and_api_restart_required_flag_work_and_cleanup_parity_file_enforces_bounds(
) {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();
    let tc_dir = fx.create_dir("/var/cache/jellyfin/transcodes");
    fx.create_dir("/mnt/af-peers/peer-a/movies");

    // 1. First EnsureDispatcherDir writes 20-aetherflow-transcode.conf -> api_restart_required=true;
    //    second idempotent call -> api_restart_required=false.
    let first = mgr.ensure_dispatcher_dir().await.unwrap();
    assert!(first.api_restart_required);
    let second = mgr.ensure_dispatcher_dir().await.unwrap();
    assert!(!second.api_restart_required);

    // 2. ScheduleApiRestart probes is-active and invokes argv-only systemd-run with fixed unit name.
    fx.runner.clear_calls();
    let restart_rep = mgr.schedule_api_restart().await.unwrap();
    assert!(restart_rep.changed);
    let calls = fx.runner.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].program, "systemctl");
    assert_eq!(
        calls[0].args,
        vec![
            "is-active".to_string(),
            format!("{TRANSCODE_API_RESTART_UNIT}.timer"),
            format!("{TRANSCODE_API_RESTART_UNIT}.service"),
        ]
    );
    assert_eq!(calls[1].program, "systemd-run");
    assert!(calls[1]
        .args
        .iter()
        .any(|a| a == &format!("--unit={TRANSCODE_API_RESTART_UNIT}")));
    assert_eq!(
        &calls[1].args[calls[1].args.len() - 4..],
        &["--", "systemctl", "restart", API_SERVICE_UNIT]
    );

    // 3. CleanupParityFile verifies regular file readability and unlinks it via unlinkat
    //    for enabled registered apps.
    mgr.install_shim().await.unwrap();
    mgr.enable_jellyfin().await.unwrap();
    let good_name = ".af-parity-0123456789abcdef0123456789abcdef.ts";
    let parity_path = tc_dir.join(good_name);
    fs::write(&parity_path, b"mpegts-payload").unwrap();
    let rep = mgr
        .cleanup_parity_file("/var/cache/jellyfin/transcodes", good_name)
        .await
        .unwrap();
    assert_eq!(
        rep,
        ParityFileCleanupReport {
            existed: true,
            size_bytes: 14,
            removed: true,
        }
    );
    assert!(!parity_path.exists());

    // Missing file returns existed=false cleanly.
    let absent = mgr
        .cleanup_parity_file("/var/cache/jellyfin/transcodes", good_name)
        .await
        .unwrap();
    assert_eq!(
        absent,
        ParityFileCleanupReport {
            existed: false,
            size_bytes: 0,
            removed: false,
        }
    );

    // Rejects invalid filenames, symlinks, and directories outside configured Jellyfin paths.
    for bad_name in [
        "other.ts",
        ".af-parity-short.ts",
        ".af-parity-0123456789ABCDEF0123456789ABCDEF.ts",
        "../.af-parity-0123456789abcdef0123456789abcdef.ts",
    ] {
        assert!(matches!(
            mgr.cleanup_parity_file("/var/cache/jellyfin/transcodes", bad_name)
                .await,
            Err(PeerTranscodeError::InvalidInput(_))
        ));
    }
    fx.create_dir("/srv/unrelated");
    assert!(matches!(
        mgr.cleanup_parity_file("/srv/unrelated", good_name).await,
        Err(PeerTranscodeError::InvalidInput(_))
    ));
    let target = tc_dir.join("real.txt");
    fs::write(&target, b"keep").unwrap();
    symlink(&target, &parity_path).unwrap();
    assert!(matches!(
        mgr.cleanup_parity_file("/var/cache/jellyfin/transcodes", good_name)
            .await,
        Err(PeerTranscodeError::Conflict(_))
    ));
    assert!(target.exists());

    // 4. BindMedia supports A-holds-media bind-aliasing (`from` under `/mnt/af-peers/<A>/...`).
    // Hold the env lock: another test sets AF_ALLOWED_FS_ROOTS, which narrows the allowed roots.
    let _env_guard = ENV_TEST_MUTEX.lock().await;
    let bind_rep = mgr
        .bind_media("/mnt/af-peers/peer-a/movies", "/srv/media/movies", false)
        .await
        .unwrap();
    assert!(bind_rep.changed);

    // 5. XML parser skips preceding prefix-matching tags like `<TranscodingTempPathFoo>`.
    let parsed = parse_jellyfin_transcoding_temp_path(
        r#"<EncodingOptions><TranscodingTempPathFoo>/ignore</TranscodingTempPathFoo><TranscodingTempPath>/srv/jf/transcodes</TranscodingTempPath></EncodingOptions>"#,
    )
    .unwrap();
    assert_eq!(parsed.as_deref(), Some("/srv/jf/transcodes"));
}

#[tokio::test]
async fn bind_media_enforces_bidirectional_allowlists_link_confinement_empty_dir_and_conditional_bindsto(
) {
    let _env_guard = ENV_TEST_MUTEX.lock().await;
    let prev_allowed = env::var_os("AF_ALLOWED_FS_ROOTS");
    env::remove_var("AF_ALLOWED_FS_ROOTS");

    let fx = TranscodeFixture::new();
    let mgr = fx.manager();
    fx.create_dir("/home/alice/movies");
    fx.create_dir("/home/admin/.ssh");
    fx.create_dir("/var/spool/cron");
    fx.create_dir("/mnt/af-peers/link1/movies/sub/4k");
    fx.create_dir("/mnt/af-peers/link10/movies");

    // 1. Worker-holds-media (`to` under `/mnt/af-peers/`):
    //    calling_link_segment enforces exact component equality (rejects link1 vs link10 prefix overlap).
    assert!(mgr
        .bind_media_with_link(
            "/home/alice/movies",
            "/mnt/af-peers/link10/movies",
            false,
            Some("link1"),
        )
        .await
        .unwrap_err()
        .is_invalid_input());
    assert!(mgr
        .bind_media_with_link(
            "/home/alice/movies",
            "/mnt/af-peers/link2/movies",
            false,
            Some("link1"),
        )
        .await
        .unwrap_err()
        .is_invalid_input());
    // Rejects `from` inside `/mnt/af-peers/` or sensitive system/user dirs.
    for bad_from in [
        "/mnt/af-peers/link10/movies",
        "/etc/ssh",
        "/root/media",
        "/var/spool/cron",
        "/home/admin/.ssh",
        "/run/aetherflow",
        "/usr/local",
    ] {
        assert!(
            mgr.bind_media_with_link(bad_from, "/mnt/af-peers/link1/movies", false, Some("link1"),)
                .await
                .unwrap_err()
                .is_invalid_input(),
            "expected InvalidInput for bad_from={bad_from}"
        );
    }

    // Valid worker-holds-media bind MUST NOT include BindsTo= or extra After= for local `from`.
    let worker_rep = mgr
        .bind_media_with_link(
            "/home/alice/movies",
            "/mnt/af-peers/link1/local-movies",
            false,
            Some("link1"),
        )
        .await
        .unwrap();
    assert!(worker_rep.changed);
    let worker_unit_text = fs::read_to_string(
        fx.root
            .join("etc/systemd/system")
            .join(&worker_rep.units[0]),
    )
    .unwrap();
    assert!(!worker_unit_text.contains("BindsTo="));
    assert_eq!(worker_unit_text.matches("After=").count(), 1);
    assert!(worker_unit_text.contains("After=local-fs.target\n"));

    // 2. Neither under `/mnt/af-peers/` is rejected.
    assert!(mgr
        .bind_media_with_link("/home/alice/movies", "/srv/media/local-only", false, None)
        .await
        .unwrap_err()
        .is_invalid_input());

    // 3. Controller-holds-media (`from` under `/mnt/af-peers/`, `to` outside `/mnt/af-peers/`):
    //    calling_link_segment enforces exact component equality on `from`.
    assert!(mgr
        .bind_media_with_link(
            "/mnt/af-peers/link10/movies",
            "/srv/media/movies",
            false,
            Some("link1"),
        )
        .await
        .unwrap_err()
        .is_invalid_input());

    // Enforce explicit allowlist on `to` (rejects `/etc`, `/home/*/.ssh`, `/home/*`, `/root`,
    // `/var/spool`, `/tmp`, `/usr`, `/var/lib/aetherflow`, exact `/var/lib/jellyfin`, prefix overlap).
    for bad_to in [
        "/etc/movies",
        "/home/admin/.ssh",
        "/home/admin/movies",
        "/root/movies",
        "/var/spool/cron",
        "/tmp/movies",
        "/usr/share/movies",
        "/var/lib/aetherflow/data",
        "/var/lib/jellyfin",
        "/var/lib/jellyfin-evil/movies",
    ] {
        assert!(
            mgr.bind_media_with_link(
                "/mnt/af-peers/link1/movies/sub/4k",
                bad_to,
                false,
                Some("link1"),
            )
            .await
            .unwrap_err()
            .is_invalid_input(),
            "expected InvalidInput for disallowed controller bind target {bad_to}"
        );
    }

    // Valid controller-holds-media bind adds conditional BindsTo=/After= on the backing 4-component
    // NFS mount unit (`/mnt/af-peers/link1/movies` -> `mnt-af\x2dpeers-link1-movies.mount`).
    let ctrl_rep = mgr
        .bind_media_with_link(
            "/mnt/af-peers/link1/movies/sub/4k",
            "/srv/media/movies_4k",
            false,
            Some("link1"),
        )
        .await
        .unwrap();
    assert!(ctrl_rep.changed);
    let ctrl_unit_text =
        fs::read_to_string(fx.root.join("etc/systemd/system").join(&ctrl_rep.units[0])).unwrap();
    let expected_backing = r"mnt-af\x2dpeers-link1-movies.mount";
    assert!(
        ctrl_unit_text.contains(&format!("BindsTo={expected_backing}\n")),
        "missing conditional BindsTo in:\n{ctrl_unit_text}"
    );
    assert!(
        ctrl_unit_text.contains(&format!("After={expected_backing}\n")),
        "missing conditional After in:\n{ctrl_unit_text}"
    );

    // Other default media roots are accepted.
    for good_to in [
        "/mnt/storage/movies",
        "/media/tv",
        "/downloads/done",
        "/data/library",
        "/var/lib/jellyfin/media",
    ] {
        let rep = mgr
            .bind_media_with_link(
                "/mnt/af-peers/link1/movies/sub/4k",
                good_to,
                false,
                Some("link1"),
            )
            .await
            .unwrap();
        assert!(rep.changed);
    }

    // 4. Empty-directory check on `to`:
    //    Non-empty existing local directory MUST be rejected with Conflict.
    let occupied = fx.create_dir("/srv/media/occupied");
    fs::write(occupied.join("existing-movie.mkv"), b"data").unwrap();
    let conflict_err = mgr
        .bind_media_with_link(
            "/mnt/af-peers/link1/movies/sub/4k",
            "/srv/media/occupied",
            false,
            Some("link1"),
        )
        .await
        .unwrap_err();
    assert!(
        conflict_err.is_conflict(),
        "expected Conflict for non-empty target dir, got {conflict_err:?}"
    );

    // Non-empty directory with an INACTIVE managed bind unit MUST still be rejected with Conflict.
    let srv_movies_dir = fx.create_dir("/srv/media/movies_4k");
    fs::write(srv_movies_dir.join("file.mkv"), b"data").unwrap();
    fx.runner.push_rule(|prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(args[0], "is-active");
        Ok(CommandOutput {
            exit_code: 3,
            stdout: "inactive\n".to_string(),
            stderr: String::new(),
        })
    });
    assert!(mgr
        .bind_media_with_link(
            "/mnt/af-peers/link1/movies/sub/4k",
            "/srv/media/movies_4k",
            true,
            Some("link1"),
        )
        .await
        .unwrap_err()
        .is_conflict());

    // Non-empty directory that IS an active managed bind mountpoint for the same unit IS allowed!
    fx.runner.push_rule(|prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(args[0], "is-active");
        Ok(CommandOutput {
            exit_code: 0,
            stdout: "active\n".to_string(),
            stderr: String::new(),
        })
    });
    let rebind_rep = mgr
        .bind_media_with_link(
            "/mnt/af-peers/link1/movies/sub/4k",
            "/srv/media/movies_4k",
            true,
            Some("link1"),
        )
        .await
        .unwrap();
    assert!(rebind_rep.changed);

    // 5. Configured `extra_bind_media_roots` and `AF_ALLOWED_FS_ROOTS` allow custom roots while
    //    still rejecting restricted system paths.
    let mut custom_cfg = fx.config();
    custom_cfg
        .extra_bind_media_roots
        .push(PathBuf::from("/custom-fixture-media"));
    let custom_mgr = PeerTranscodeManager::new(custom_cfg, fx.runner.clone()).unwrap();
    assert!(custom_mgr
        .bind_media_with_link(
            "/mnt/af-peers/link1/movies/sub/4k",
            "/custom-fixture-media/anime",
            false,
            Some("link1"),
        )
        .await
        .is_ok());

    env::set_var("AF_ALLOWED_FS_ROOTS", "/tank/library,/etc");
    assert!(mgr
        .bind_media_with_link(
            "/mnt/af-peers/link1/movies/sub/4k",
            "/tank/library/films",
            false,
            Some("link1"),
        )
        .await
        .is_ok());
    // `/etc` stays rejected even if present in AF_ALLOWED_FS_ROOTS!
    assert!(mgr
        .bind_media_with_link(
            "/mnt/af-peers/link1/movies/sub/4k",
            "/etc/films",
            false,
            Some("link1"),
        )
        .await
        .unwrap_err()
        .is_invalid_input());

    if let Some(prev) = prev_allowed {
        env::set_var("AF_ALLOWED_FS_ROOTS", prev);
    } else {
        env::remove_var("AF_ALLOWED_FS_ROOTS");
    }
}

#[tokio::test]
async fn transcode_env_file_is_0640_idempotent_secret_free_and_wired_to_all_four_units() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    // 1. Direct idempotent helper creates `0640` file documenting both env vars and never overwrites.
    assert!(mgr.ensure_transcode_env_file().unwrap());
    let env_path = fx.root.join("etc/aetherflow-transcode/transcode.env");
    assert_eq!(
        fs::metadata(&env_path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    let initial = fs::read_to_string(&env_path).unwrap();
    assert!(initial.contains("AF_TRANSCODE_REAL_FFMPEG"));
    assert!(initial.contains("AF_TRANSCODE_WORKER_MAX_JOBS"));
    assert!(!initial.contains("AES_MASTER_KEY"));
    assert!(!initial.contains("JWT_SECRET"));

    // Simulate operator edit; subsequent calls MUST NOT overwrite.
    let operator_content =
        "# Operator tuned\nAF_TRANSCODE_WORKER_MAX_JOBS=12\nAF_TRANSCODE_REAL_FFMPEG=/opt/ffmpeg/bin/ffmpeg\n";
    fs::write(&env_path, operator_content).unwrap();
    assert!(!mgr.ensure_transcode_env_file().unwrap());

    // 2. Provision all 4 consuming units and verify EnvironmentFile=-/etc/aetherflow-transcode/transcode.env.
    mgr.ensure_dispatcher_dir().await.unwrap();
    mgr.install_shim().await.unwrap();
    mgr.enable_jellyfin().await.unwrap();
    mgr.install_worker_unit().await.unwrap();

    // Operator edits remain completely untouched.
    assert_eq!(fs::read_to_string(&env_path).unwrap(), operator_content);

    let worker_unit = fs::read_to_string(
        fx.root
            .join("etc/systemd/system/af-transcode-worker.service"),
    )
    .unwrap();
    let jellyfin_dropin = fs::read_to_string(
        fx.root
            .join("etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.conf"),
    )
    .unwrap();
    let api_dropin = fs::read_to_string(
        fx.root
            .join("etc/systemd/system/aetherflow-api.service.d/20-aetherflow-transcode.conf"),
    )
    .unwrap();
    let runner_dropin_path = fx
        .root
        .join("etc/systemd/system/aetherflow-runner.service.d/20-aetherflow-transcode.conf");
    let runner_dropin = fs::read_to_string(&runner_dropin_path).unwrap();

    let expected_env_line = format!("EnvironmentFile=-{DEFAULT_TRANSCODE_ENV_FILE}\n");
    for (label, content) in [
        ("worker", &worker_unit),
        ("jellyfin", &jellyfin_dropin),
        ("api", &api_dropin),
        ("runner", &runner_dropin),
    ] {
        assert!(
            content.starts_with(PEER_MANAGED_HEADER),
            "{label} missing managed header"
        );
        assert!(
            content.contains(&expected_env_line),
            "{label} missing EnvironmentFile=-/etc/aetherflow-transcode/transcode.env:\n{content}"
        );
    }
    // NEVER load `/etc/aetherflow/aetherflow.env` into worker or jellyfin!
    assert!(!worker_unit.contains("aetherflow.env"));
    assert!(!jellyfin_dropin.contains("aetherflow.env"));

    // 3. Because dispatcher IS installed, RemoveWorkerUnit keeps the runner drop-in.
    mgr.remove_worker_unit().await.unwrap();
    assert!(runner_dropin_path.exists());

    // 4. On a worker-only host (no dispatcher installed), RemoveWorkerUnit cleans up runner drop-in!
    let fx_worker_only = TranscodeFixture::new();
    let mgr_worker_only = fx_worker_only.manager();
    mgr_worker_only.install_worker_unit().await.unwrap();
    let worker_only_runner_dropin = fx_worker_only
        .root
        .join("etc/systemd/system/aetherflow-runner.service.d/20-aetherflow-transcode.conf");
    assert!(worker_only_runner_dropin.exists());
    mgr_worker_only.remove_worker_unit().await.unwrap();
    assert!(!worker_only_runner_dropin.exists());
}

#[tokio::test]
async fn worker_unit_hardening_and_dynamic_readwritepaths_dropin_lifecycle() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();
    fx.create_dir("/srv/media/movies");

    mgr.install_worker_unit().await.unwrap();
    let unit_text = fs::read_to_string(
        fx.root
            .join("etc/systemd/system/af-transcode-worker.service"),
    )
    .unwrap();
    for expected in [
        "User=jellyfin\n",
        "Group=af-transcode\n",
        "SupplementaryGroups=render video af-transcode jellyfin\n",
        "PrivateNetwork=yes\n",
        "RestrictAddressFamilies=AF_UNIX\n",
        "ProtectSystem=strict\n",
        "ProtectHome=read-only\n",
        "CacheDirectory=aetherflow-transcode-worker\n",
        "CacheDirectoryMode=0750\n",
        "WorkingDirectory=/run/aetherflow-transcode-worker\n",
        "Environment=MESA_SHADER_CACHE_DIR=/var/cache/aetherflow-transcode-worker/mesa-cache\n",
        "Environment=MESA_SHADER_CACHE_MAX_SIZE=512M\n",
        "DevicePolicy=closed\n",
        "DeviceAllow=char-drm rw\n",
        "DeviceAllow=/dev/dri rw\n",
        "DeviceAllow=/dev/kfd rw\n",
        "DeviceAllow=char-nvidia-frontend rw\n",
        "DeviceAllow=char-nvidia-uvm rw\n",
        "DeviceAllow=char-nvidia-caps rw\n",
        "DeviceAllow=/dev/nvidiactl rw\n",
        "DeviceAllow=/dev/nvidia-modeset rw\n",
        "DeviceAllow=/dev/nvidia-uvm rw\n",
        "DeviceAllow=/dev/nvidia-uvm-tools rw\n",
        "ReadWritePaths=-/run/aetherflow-transcode-worker -/var/cache/jellyfin -/var/cache/silo\n",
        "EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n",
    ] {
        assert!(
            unit_text.contains(expected),
            "missing hardening directive {expected:?} in:\n{unit_text}"
        );
    }
    assert!(!unit_text.contains("aetherflow.env"));

    let paths_dropin = fx.root.join(
        "etc/systemd/system/af-transcode-worker.service.d/30-aetherflow-transcode-paths.conf",
    );
    assert!(!paths_dropin.exists());

    // MountTranscodeDirs writes 30-aetherflow-transcode-paths.conf and restarts active worker.
    fx.runner.clear_calls();
    mgr.mount_transcode_dirs(
        "seedbox-1",
        "10.231.0.1",
        &["/var/cache/jellyfin/transcodes".to_string()],
    )
    .await
    .unwrap();
    let text1 = fs::read_to_string(&paths_dropin).unwrap();
    assert!(text1.starts_with(PEER_MANAGED_HEADER));
    assert!(text1.contains("ReadWritePaths=-/var/cache/jellyfin/transcodes\n"));
    assert!(fx.runner.calls().iter().any(|c| c.program == "systemctl"
        && c.args
            == vec![
                "restart".to_string(),
                PEER_TRANSCODE_WORKER_UNIT.to_string()
            ]));

    // Read-only BindMedia does NOT add to ReadWritePaths= and does NOT restart worker.
    fx.runner.clear_calls();
    mgr.bind_media_with_link(
        "/srv/media/movies",
        "/mnt/af-peers/seedbox-1/movies",
        false,
        Some("seedbox-1"),
    )
    .await
    .unwrap();
    assert_eq!(fs::read_to_string(&paths_dropin).unwrap(), text1);
    assert!(!fx.runner.calls().iter().any(|c| c.program == "systemctl"
        && c.args
            == vec![
                "restart".to_string(),
                PEER_TRANSCODE_WORKER_UNIT.to_string()
            ]));

    // Writable BindMedia adds path to 30-aetherflow-transcode-paths.conf and restarts active worker.
    fx.runner.clear_calls();
    mgr.bind_media_with_link(
        "/srv/media/movies",
        "/mnt/af-peers/seedbox-1/movies",
        true,
        Some("seedbox-1"),
    )
    .await
    .unwrap();
    let text2 = fs::read_to_string(&paths_dropin).unwrap();
    assert!(text2.contains(
        "ReadWritePaths=-/mnt/af-peers/seedbox-1/movies -/var/cache/jellyfin/transcodes\n"
    ));
    assert!(fx.runner.calls().iter().any(|c| c.program == "systemctl"
        && c.args
            == vec![
                "restart".to_string(),
                PEER_TRANSCODE_WORKER_UNIT.to_string()
            ]));

    // RemoveBindMedia removes bind path from drop-in and restarts active worker.
    fx.runner.clear_calls();
    mgr.remove_bind_media("/mnt/af-peers/seedbox-1/movies")
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&paths_dropin).unwrap(), text1);
    assert!(fx.runner.calls().iter().any(|c| c.program == "systemctl"
        && c.args
            == vec![
                "restart".to_string(),
                PEER_TRANSCODE_WORKER_UNIT.to_string()
            ]));

    // When worker is inactive, RemoveTranscodeMounts removes drop-in WITHOUT restarting worker.
    fx.runner.set_worker_active(false);
    fx.runner.clear_calls();
    mgr.remove_transcode_mounts("seedbox-1", &["/var/cache/jellyfin/transcodes".to_string()])
        .await
        .unwrap();
    assert!(!paths_dropin.exists());
    assert!(!fx.runner.calls().iter().any(|c| c.program == "systemctl"
        && c.args
            == vec![
                "restart".to_string(),
                PEER_TRANSCODE_WORKER_UNIT.to_string()
            ]));

    // RemoveWorkerUnit deletes 30-aetherflow-transcode-paths.conf if still present.
    mgr.mount_transcode_dirs(
        "seedbox-1",
        "10.231.0.1",
        &["/var/cache/jellyfin/transcodes".to_string()],
    )
    .await
    .unwrap();
    assert!(paths_dropin.exists());
    mgr.remove_worker_unit().await.unwrap();
    assert!(!paths_dropin.exists());
}

// ─────────────────────────────────────────────────────────────────────────────
// Issue #14: Jellyfin must really run the shim, and the jellyfin user must be able to execute it.
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn shim_check_runs_with_a_clean_environment_and_only_the_real_ffmpeg_override() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager_with_shim().await;
    // The runner's own environment (aetherflow.env secrets) must never reach a jellyfin process.
    mgr.enable_jellyfin().await.unwrap();
    let setpriv = fx
        .runner
        .calls()
        .into_iter()
        .find(|c| c.program == "setpriv")
        .unwrap();
    assert!(setpriv.args.contains(&"--reset-env".to_string()));
    assert!(!setpriv
        .args
        .iter()
        .any(|a| a.contains("AES_MASTER_KEY") || a.contains("JWT_SECRET")));

    // An operator's AF_TRANSCODE_REAL_FFMPEG reaches the shim, which cannot read transcode.env.
    fs::write(
        fx.root.join("etc/aetherflow-transcode/transcode.env"),
        "# tuned\nAF_TRANSCODE_WORKER_MAX_JOBS=4\nAF_TRANSCODE_REAL_FFMPEG=\"/opt/ffmpeg/bin/ffmpeg\"\n",
    )
    .unwrap();
    fx.runner.clear_calls();
    mgr.enable_jellyfin().await.unwrap();
    let setpriv = fx.runner.calls().into_iter().next().unwrap();
    assert_eq!(setpriv.program, "setpriv");
    let tail: Vec<&str> = setpriv.args.iter().map(String::as_str).skip(3).collect();
    let shim = fx
        .root
        .join("usr/lib/aetherflow/transcode/ffmpeg")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        tail,
        vec![
            "--reset-env",
            "--",
            "env",
            "AF_TRANSCODE_REAL_FFMPEG=/opt/ffmpeg/bin/ffmpeg",
            shim.as_str(),
            "-version",
        ]
    );
}

#[tokio::test]
async fn mount_and_remove_multi_app_roots_parent_creation_0755_and_traverse_ox_marker_lifecycle() {
    let fx = TranscodeFixture::new();
    let my_uid = unsafe { libc::geteuid() };
    let my_gid = unsafe { libc::getegid() };

    // Worker identity distinct from fixture file owner (my_uid:my_gid) so 0750 denies worker traverse.
    let mut cfg = fx.config();
    cfg.jellyfin_identity_override = Some((my_uid.saturating_add(50), my_gid.saturating_add(50)));
    cfg.transcode_group_gid_override = Some(my_gid.saturating_add(51));
    let mgr = PeerTranscodeManager::new(cfg, fx.runner.clone()).unwrap();

    // 1. Missing parent /var/cache/silo is created as 0755 with NO traverse marker.
    let rep1 = mgr
        .mount_transcode_dirs(
            "ctrl-1",
            "10.231.0.1",
            &["/var/cache/silo/transcode".to_string()],
        )
        .await
        .unwrap();
    assert!(rep1.changed);
    let silo_cache = fx.root.join("var/cache/silo");
    assert!(silo_cache.is_dir());
    assert_eq!(
        fs::metadata(&silo_cache).unwrap().permissions().mode() & 0o777,
        0o755
    );
    let marker_path = fx
        .root
        .join("var/lib/aetherflow/peer-transcode/traverse-ox-silo.marker");
    assert!(!marker_path.exists());
    let worker_paths_dropin = fs::read_to_string(fx.root.join(
        "etc/systemd/system/af-transcode-worker.service.d/30-aetherflow-transcode-paths.conf",
    ))
    .unwrap();
    assert!(worker_paths_dropin.contains("ReadWritePaths=-/var/cache/silo/transcode\n"));

    // Clean up and verify 0755 parent is NOT stripped when no marker existed.
    mgr.remove_transcode_mounts("ctrl-1", &["/var/cache/silo/transcode".to_string()])
        .await
        .unwrap();
    assert_eq!(
        fs::metadata(&silo_cache).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // 2. Pre-existing 0750 /var/cache/silo owned by foreign account (denying worker traverse):
    //    adds ONLY o+x (0750 -> 0751) and writes marker under /var/lib/aetherflow/peer-transcode/.
    //    Pre-create /var/lib/aetherflow as 0750 to mirror production aetherflow-api StateDirectory.
    let af_data = fx.create_dir("/var/lib/aetherflow");
    fs::set_permissions(&af_data, fs::Permissions::from_mode(0o750)).unwrap();
    fs::set_permissions(&silo_cache, fs::Permissions::from_mode(0o750)).unwrap();

    mgr.mount_transcode_dirs(
        "ctrl-1",
        "10.231.0.1",
        &[
            "/var/cache/silo/transcode".to_string(),
            "/var/cache/silo/af-tmp".to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(
        fs::metadata(&silo_cache).unwrap().permissions().mode() & 0o777,
        0o751
    );
    assert!(marker_path.exists());
    let marker_text = fs::read_to_string(&marker_path).unwrap();
    assert!(marker_text.starts_with(PEER_MANAGED_HEADER));
    assert!(marker_text.contains("path=/var/cache/silo\n"));

    // Removing ONE of two mounts under /var/cache/silo MUST keep 0751 and marker!
    mgr.remove_transcode_mounts("ctrl-1", &["/var/cache/silo/transcode".to_string()])
        .await
        .unwrap();
    assert_eq!(
        fs::metadata(&silo_cache).unwrap().permissions().mode() & 0o777,
        0o751
    );
    assert!(marker_path.exists());

    // Removing the LAST mount under /var/cache/silo restores 0751 -> 0750 and removes marker!
    mgr.remove_transcode_mounts("ctrl-1", &["/var/cache/silo/af-tmp".to_string()])
        .await
        .unwrap();
    assert_eq!(
        fs::metadata(&silo_cache).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert!(!marker_path.exists());

    // 3. Rollback on mount failure restores o+x and deletes marker!
    fx.runner.push_rule(|_, _| {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    }); // daemon-reload ok
    fx.runner.push_rule(|_, _| {
        Ok(CommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "nfs mount failed".to_string(),
        })
    }); // start fails
    assert!(mgr
        .mount_transcode_dirs(
            "ctrl-1",
            "10.231.0.1",
            &["/var/cache/silo/transcode".to_string()],
        )
        .await
        .is_err());
    assert_eq!(
        fs::metadata(&silo_cache).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert!(!marker_path.exists());

    // 4. Rejects unregistered app paths, prefix tricks, nested grandchildren, and symlink escapes.
    for bad in [
        "/var/cache/silox/transcode",
        "/var/lib/silo/downloads",
        "/var/cache/silo/a/b",
        "/srv/other/transcode",
    ] {
        assert!(
            mgr.mount_transcode_dirs("ctrl-1", "10.231.0.1", &[bad.to_string()])
                .await
                .unwrap_err()
                .is_invalid_input(),
            "expected InvalidInput for {bad}"
        );
    }

    fs::remove_dir_all(&silo_cache).unwrap();
    let escape_target = fx.create_dir("/tmp/escape-target");
    symlink(&escape_target, &silo_cache).unwrap();
    assert!(mgr
        .mount_transcode_dirs(
            "ctrl-1",
            "10.231.0.1",
            &["/var/cache/silo/transcode".to_string()],
        )
        .await
        .unwrap_err()
        .is_invalid_input());
    assert!(!marker_path.exists());
}

#[tokio::test]
async fn export_app_transcode_dirs_and_legacy_export_enforce_registered_app_allowlist_and_identity()
{
    let fx = TranscodeFixture::new();
    fx.create_dir("/home/admin");
    fx.create_dir("/var/lib/silo");
    fx.create_dir("/var/lib/jellyfin");
    fx.create_dir("/srv/unrelated");
    fx.create_dir("/var/cache/jellyfin/transcodes");
    fx.create_dir("/var/cache/jellyfin/custom-child");
    fx.create_dir("/var/cache/jellyfin/nested/deep");
    fx.create_dir("/var/cache/silo/transcode");
    fx.create_dir("/srv/silo-custom-tc");
    let silo_etc = fx.create_dir("/etc/silo");
    fs::write(
        silo_etc.join("silo.env"),
        "SILO_TRANSCODE_DIR=/srv/silo-custom-tc\n",
    )
    .unwrap();

    // 1. With only Jellyfin installed: Silo paths rejected because Silo account is absent.
    let jf_only = fx.manager();
    assert!(jf_only
        .export_app_transcode_dirs(
            "link-s1",
            "10.231.0.2",
            &[TranscodeExportEntry {
                path: "/var/cache/silo/transcode".to_string(),
                uid: FIXTURE_SILO_UID,
                gid: FIXTURE_SILO_GID,
            }],
        )
        .await
        .unwrap_err()
        .is_invalid_input());

    // 2. With both Jellyfin and Silo installed:
    let mut cfg = fx.config();
    cfg.silo_identity_override = Some((FIXTURE_SILO_UID, FIXTURE_SILO_GID));
    let mgr = PeerTranscodeManager::new(cfg, fx.runner.clone()).unwrap();

    // Non-registered paths rejected by both ExportAppTranscodeDirs and legacy ExportTranscodeDirs.
    for (bad_path, uid, gid) in [
        ("/home/admin", 1000, 1000),
        ("/var/lib/silo", FIXTURE_SILO_UID, FIXTURE_SILO_GID),
        (
            "/var/lib/jellyfin",
            FIXTURE_JELLYFIN_UID,
            FIXTURE_JELLYFIN_GID,
        ),
        ("/srv/unrelated", FIXTURE_JELLYFIN_UID, FIXTURE_JELLYFIN_GID),
        (
            "/var/cache/jellyfin/nested/deep",
            FIXTURE_JELLYFIN_UID,
            FIXTURE_JELLYFIN_GID,
        ),
    ] {
        assert!(
            mgr.export_app_transcode_dirs(
                "link-s1",
                "10.231.0.2",
                &[TranscodeExportEntry {
                    path: bad_path.to_string(),
                    uid,
                    gid,
                }],
            )
            .await
            .unwrap_err()
            .is_invalid_input(),
            "expected InvalidInput for {bad_path}"
        );
        assert!(
            mgr.export_transcode_dirs("link-s1", "10.231.0.2", uid, gid, &[bad_path.to_string()])
                .await
                .unwrap_err()
                .is_invalid_input(),
            "expected legacy InvalidInput for {bad_path}"
        );
    }

    // Mismatched UID/GID for registered paths rejected (cross-app and arbitrary UID).
    for (path, wrong_uid, wrong_gid) in [
        (
            "/var/cache/silo/transcode",
            FIXTURE_JELLYFIN_UID,
            FIXTURE_JELLYFIN_GID,
        ),
        (
            "/srv/silo-custom-tc",
            FIXTURE_JELLYFIN_UID,
            FIXTURE_JELLYFIN_GID,
        ),
        (
            "/var/cache/jellyfin/transcodes",
            FIXTURE_SILO_UID,
            FIXTURE_SILO_GID,
        ),
        ("/var/cache/jellyfin/transcodes", 1000, 1000),
        (
            "/var/cache/jellyfin/transcodes",
            FIXTURE_JELLYFIN_UID,
            FIXTURE_SILO_GID,
        ),
    ] {
        assert!(
            mgr.export_app_transcode_dirs(
                "link-s1",
                "10.231.0.2",
                &[TranscodeExportEntry {
                    path: path.to_string(),
                    uid: wrong_uid,
                    gid: wrong_gid,
                }],
            )
            .await
            .unwrap_err()
            .is_invalid_input(),
            "expected uid/gid mismatch rejection for {path} ({wrong_uid}:{wrong_gid})"
        );
    }

    // Valid registered app inspected dirs + direct cache_root child with matching service accounts succeed!
    let ok_rep = mgr
        .export_app_transcode_dirs(
            "link-s1",
            "10.231.0.2",
            &[
                TranscodeExportEntry {
                    path: "/var/cache/jellyfin/custom-child".to_string(),
                    uid: FIXTURE_JELLYFIN_UID,
                    gid: FIXTURE_JELLYFIN_GID,
                },
                TranscodeExportEntry {
                    path: "/srv/silo-custom-tc".to_string(),
                    uid: FIXTURE_SILO_UID,
                    gid: FIXTURE_SILO_GID,
                },
            ],
        )
        .await
        .unwrap();
    assert!(ok_rep.changed);
}

#[tokio::test]
async fn ensure_transcode_env_file_strips_world_bits_on_existing_file() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();
    let env_dir = fx.create_dir("/etc/aetherflow-transcode");
    let env_path = env_dir.join("transcode.env");
    let operator_body = "AF_TRANSCODE_WORKER_MAX_JOBS=4\n";
    fs::write(&env_path, operator_body).unwrap();

    for (initial_mode, expected_mode) in [(0o644, 0o640), (0o605, 0o640), (0o667, 0o660)] {
        fs::set_permissions(&env_path, fs::Permissions::from_mode(initial_mode)).unwrap();
        let created = mgr.ensure_transcode_env_file().unwrap();
        assert!(!created);
        let actual = fs::metadata(&env_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            actual, expected_mode,
            "expected mode {expected_mode:04o} from {initial_mode:04o}, got {actual:04o}"
        );
        assert_eq!(fs::read_to_string(&env_path).unwrap(), operator_body);
    }
}

#[tokio::test]
async fn ensure_dispatcher_dir_refuses_unmanaged_or_symlinked_jellyfin_env() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    let jf_dir = fx.create_dir("/etc/systemd/system/jellyfin.service.d");
    let jf_conf = jf_dir.join(JELLYFIN_TRANSCODE_DROPIN_NAME);
    let jf_env = jf_dir.join(JELLYFIN_FFMPEG_ENV_NAME);

    // 1. Legacy managed `.conf` + unmanaged `.env`: refused before mutating dispatcher files.
    let legacy_conf = format!(
        "{PEER_MANAGED_HEADER}\n\
         [Service]\n\
         EnvironmentFile=-/etc/aetherflow/transcode.env\n\
         Environment=JELLYFIN_FFMPEG={DEFAULT_TRANSCODE_SHIM_PATH}\n\
         Environment=TMPDIR={DEFAULT_JELLYFIN_TMP_DIR}\n"
    );
    let unmanaged_env = "JELLYFIN_FFMPEG_OPT=--ffmpeg=/usr/local/bin/custom-ffmpeg\n";
    fs::write(&jf_conf, &legacy_conf).unwrap();
    fs::write(&jf_env, unmanaged_env).unwrap();

    let err = mgr.ensure_dispatcher_dir().await.unwrap_err();
    assert!(
        err.is_unmanaged_file(),
        "expected UnmanagedFile for legacy conf + unmanaged env, got {err:?}"
    );
    assert_eq!(fs::read_to_string(&jf_conf).unwrap(), legacy_conf);
    assert_eq!(fs::read_to_string(&jf_env).unwrap(), unmanaged_env);
    assert!(!fx
        .root
        .join("etc/tmpfiles.d/aetherflow-transcode.conf")
        .exists());

    // 2. Already-migrated managed `.conf` + unmanaged `.env`: still refused and untouched.
    let migrated_conf = render_jellyfin_transcode_dropin(
        DEFAULT_TRANSCODE_ENV_FILE,
        "/etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.env",
    );
    fs::write(&jf_conf, &migrated_conf).unwrap();

    let err = mgr.ensure_dispatcher_dir().await.unwrap_err();
    assert!(
        err.is_unmanaged_file(),
        "expected UnmanagedFile for migrated conf + unmanaged env, got {err:?}"
    );
    assert_eq!(fs::read_to_string(&jf_env).unwrap(), unmanaged_env);

    // 3. Symlinked `.env`: refused with Conflict.
    let decoy = fx.root.join("decoy.env");
    fs::write(
        &decoy,
        render_jellyfin_ffmpeg_env_file(DEFAULT_TRANSCODE_SHIM_PATH),
    )
    .unwrap();
    fs::remove_file(&jf_env).unwrap();
    symlink(&decoy, &jf_env).unwrap();

    let err = mgr.ensure_dispatcher_dir().await.unwrap_err();
    assert!(
        matches!(err, PeerTranscodeError::Conflict(_)),
        "expected Conflict for symlinked jellyfin env, got {err:?}"
    );
}
