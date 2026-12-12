use super::*;
use crate::package_executor::PackageExecutorError;
use crate::{
    build_runner_router, dispatch_peer_transcode, resolve_af_transcode_binary,
    serve_runner_connections, ENV_TEST_MUTEX,
};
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

    fn set_silo_pid(&self, pid: Option<u32>) {
        *self.default_silo_pid.lock().unwrap() = pid;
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
const FIXTURE_SILO_PID: u32 = 5252;
const FIXTURE_SILO_UID: u32 = 109;
const FIXTURE_SILO_GID: u32 = 115;
const FIXTURE_TRANSCODE_GID: u32 = 65001;

fn silo_main_pid_args() -> Vec<String> {
    strings(&["show", "--property=MainPID", "--value", SILO_SERVICE_UNIT])
}

fn silo_shim_exec_call(fx: &TranscodeFixture) -> RecordedCall {
    RecordedCall {
        program: "setpriv".to_string(),
        args: vec![
            format!("--reuid={FIXTURE_SILO_UID}"),
            format!("--regid={FIXTURE_SILO_GID}"),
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

    fn set_silo_process(&self, env: &[&str]) {
        let dir = self.root.join("proc").join(FIXTURE_SILO_PID.to_string());
        fs::create_dir_all(&dir).expect("create fake silo proc dir");
        let join = |items: &[&str]| -> Vec<u8> {
            items.iter().flat_map(|i| i.bytes().chain([0])).collect()
        };
        fs::write(
            dir.join("cmdline"),
            join(&["/opt/silo/silo", "--env", "/etc/silo/silo.env"]),
        )
        .expect("write fake silo cmdline");
        fs::write(dir.join("environ"), join(env)).expect("write fake silo environ");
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
async fn unix_socket_roundtrip_dispatches_requests_and_preserves_typed_errors() {
    let _env_guard = ENV_TEST_MUTEX.lock().await;
    let fx = TranscodeFixture::new();
    let mgr = Arc::new(fx.manager());

    // Use a short socket path under /tmp to stay well below Linux SUN_LEN (108 bytes).
    let sock_dir = PathBuf::from(format!(
        "/tmp/af-pt-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    fs::create_dir_all(&sock_dir).expect("create short sock dir");
    fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o700)).expect("chmod sock dir");
    let sock_path = sock_dir.join("r.sock");
    let listener = tokio::net::UnixListener::bind(&sock_path).expect("bind test runner socket");
    let router = build_runner_router().layer(Extension(mgr));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let _ = serve_runner_connections(listener, router, async move {
            let _ = shutdown_rx.await;
        })
        .await;
    });

    // Router creation alone must be completely dormant.
    assert!(fx.runner.calls().is_empty());

    let prev_sock = env::var_os("AETHERFLOW_RUNNER_SOCK");
    env::set_var("AETHERFLOW_RUNNER_SOCK", &sock_path);

    let result = std::panic::AssertUnwindSafe(async {
        // Inspect over socket
        let inspected = dispatch_peer_transcode(&PeerTranscodeRequest::InspectJellyfinPaths)
            .await
            .expect("dispatch inspect")
            .into_jellyfin_paths()
            .expect("jellyfin paths variant");
        assert_eq!(
            inspected.transcoding_temp_path,
            DEFAULT_JELLYFIN_TRANSCODE_DIR
        );
        assert_eq!(inspected.jellyfin_uid, Some(108));

        // EnsureDispatcherDir over socket
        let ensured = dispatch_peer_transcode(&PeerTranscodeRequest::EnsureDispatcherDir)
            .await
            .expect("dispatch ensure dispatcher dir")
            .into_mutation()
            .expect("mutation variant");
        assert!(ensured.changed);

        // UnmanagedFile error preserves exact typed variant across Unix socket
        let dropin_dir = fx.create_dir("/etc/systemd/system/jellyfin.service.d");
        fs::write(
            dropin_dir.join(JELLYFIN_TRANSCODE_DROPIN_NAME),
            "[Service]\nEnvironment=JELLYFIN_FFMPEG=/custom\n",
        )
        .unwrap();
        let err = dispatch_peer_transcode(&PeerTranscodeRequest::DisableJellyfin)
            .await
            .unwrap_err();
        assert!(
            err.is_unmanaged_file(),
            "expected UnmanagedFile across socket, got {err:?}"
        );
        assert_eq!(err.error_code(), "unmanaged_file");
        assert_eq!(err.http_status(), StatusCode::CONFLICT);

        // InvalidInput preserves exact typed variant across Unix socket
        let bad_uid = dispatch_peer_transcode(&PeerTranscodeRequest::ExportTranscodeDirs {
            link_id: "media-2".to_string(),
            tunnel_ip: "10.231.0.2".to_string(),
            uid: 0,
            gid: 114,
            paths: vec!["/var/cache/jellyfin/transcodes".to_string()],
        })
        .await
        .unwrap_err();
        assert!(bad_uid.is_invalid_input());
        assert_eq!(bad_uid.http_status(), StatusCode::BAD_REQUEST);
    });
    let outcome = futures::FutureExt::catch_unwind(result).await;

    if let Some(prev) = prev_sock {
        env::set_var("AETHERFLOW_RUNNER_SOCK", prev);
    } else {
        env::remove_var("AETHERFLOW_RUNNER_SOCK");
    }
    let _ = shutdown_tx.send(());
    let _ = server.await;
    let _ = fs::remove_dir_all(&sock_dir);
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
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
async fn mount_transcode_dirs_atomic_rollback_removes_units_and_empty_newly_created_dirs() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    // `/var/cache/jellyfin` pre-exists; child mount dirs do NOT exist beforehand.
    let preexisting_parent = fx.create_dir("/var/cache/jellyfin");
    let created_tmp = fx.root.join("var/cache/jellyfin/af-tmp");
    let created_tc = fx.root.join("var/cache/jellyfin/transcodes");
    assert!(!created_tmp.exists());
    assert!(!created_tc.exists());

    let created_tmp_c = created_tmp.clone();
    let created_tc_c = created_tc.clone();

    // 1: daemon-reload OK
    fx.runner.push_rule(|prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(args, &["daemon-reload".to_string()]);
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    });
    // 2: start var-cache-jellyfin.mount OK
    fx.runner.push_rule(|prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(
            args,
            &["start".to_string(), "var-cache-jellyfin.mount".to_string()]
        );
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    });
    // 3: start var-cache-jellyfin-af\x2dtmp.mount creates empty dir and succeeds
    fx.runner.push_rule(move |prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(
            args,
            &[
                "start".to_string(),
                r"var-cache-jellyfin-af\x2dtmp.mount".to_string()
            ]
        );
        fs::create_dir_all(&created_tmp_c).unwrap();
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    });
    // 4: start var-cache-jellyfin-transcodes.mount creates empty dir then fails
    fx.runner.push_rule(move |prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(
            args,
            &[
                "start".to_string(),
                "var-cache-jellyfin-transcodes.mount".to_string()
            ]
        );
        fs::create_dir_all(&created_tc_c).unwrap();
        Ok(CommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "simulated nfs mount timeout".to_string(),
        })
    });

    let err = mgr
        .mount_transcode_dirs(
            "seedbox-1",
            "10.231.0.1",
            &[
                "/var/cache/jellyfin".to_string(),
                "/var/cache/jellyfin/af-tmp".to_string(),
                "/var/cache/jellyfin/transcodes".to_string(),
            ],
        )
        .await
        .unwrap_err();
    assert!(matches!(err, PeerTranscodeError::Runtime(_)));

    // Verify already-started units were stopped in reverse order and daemon-reload ran.
    let calls = fx.runner.calls();
    let stop_pos_tmp = calls
        .iter()
        .position(|c| {
            c.program == "systemctl"
                && c.args
                    == vec![
                        "stop".to_string(),
                        r"var-cache-jellyfin-af\x2dtmp.mount".to_string(),
                    ]
        })
        .expect("af-tmp unit stopped");
    let stop_pos_parent = calls
        .iter()
        .position(|c| {
            c.program == "systemctl"
                && c.args == vec!["stop".to_string(), "var-cache-jellyfin.mount".to_string()]
        })
        .expect("parent unit stopped");
    assert!(stop_pos_tmp < stop_pos_parent);
    assert_eq!(
        calls.last().unwrap(),
        &RecordedCall {
            program: "systemctl".to_string(),
            args: vec!["daemon-reload".to_string()],
        }
    );

    // All newly created units and worker paths drop-in are cleaned up.
    assert!(!fx
        .root
        .join("etc/systemd/system/var-cache-jellyfin.mount")
        .exists());
    assert!(!fx
        .root
        .join(r"etc/systemd/system/var-cache-jellyfin-af\x2dtmp.mount")
        .exists());
    assert!(!fx
        .root
        .join("etc/systemd/system/var-cache-jellyfin-transcodes.mount")
        .exists());
    assert!(!fx
        .root
        .join("etc/systemd/system/af-transcode-worker.service.d/30-aetherflow-transcode-paths.conf")
        .exists());

    // Newly created empty mount dirs were removed, while pre-existing parent dir was preserved!
    assert!(!created_tmp.exists());
    assert!(!created_tc.exists());
    assert!(preexisting_parent.exists());
}

#[tokio::test]
async fn export_transcode_dirs_prunes_same_st_dev_children_and_preserves_distinct_fs_children() {
    // 1. Unit-test pure pruning semantics including prefix overlap and nested filesystem crossings.
    let pruned_same = prune_same_device_descendant_exports(&[
        ("/var/cache/jellyfin".to_string(), 100),
        ("/var/cache/jellyfin/af-tmp".to_string(), 100),
        ("/var/cache/jellyfin/transcodes".to_string(), 100),
        ("/var/cache/jellyfin2".to_string(), 100),
    ]);
    assert_eq!(
        pruned_same,
        vec![
            "/var/cache/jellyfin".to_string(),
            "/var/cache/jellyfin2".to_string(),
        ]
    );

    let pruned_mixed = prune_same_device_descendant_exports(&[
        ("/var/cache/jellyfin".to_string(), 100),
        ("/var/cache/jellyfin/af-tmp".to_string(), 100),
        ("/var/cache/jellyfin/transcodes".to_string(), 200),
        ("/var/cache/jellyfin/transcodes/inner".to_string(), 100),
    ]);
    assert_eq!(
        pruned_mixed,
        vec![
            "/var/cache/jellyfin".to_string(),
            "/var/cache/jellyfin/transcodes".to_string(),
            "/var/cache/jellyfin/transcodes/inner".to_string(),
        ]
    );

    // 2. End-to-end ExportTranscodeDirs on same real filesystem prunes strict descendants.
    let fx = TranscodeFixture::new();
    fx.create_dir("/var/cache/jellyfin");
    fx.create_dir("/var/cache/jellyfin/af-tmp");
    fx.create_dir("/var/cache/jellyfin/transcodes");
    let mgr = fx.manager();

    let all_three = vec![
        "/var/cache/jellyfin".to_string(),
        "/var/cache/jellyfin/af-tmp".to_string(),
        "/var/cache/jellyfin/transcodes".to_string(),
    ];
    let rep_same = mgr
        .export_transcode_dirs("media-2", "10.231.0.2", 108, 114, &all_three)
        .await
        .unwrap();
    assert!(rep_same.changed);
    let export_file = fx
        .root
        .join("etc/exports.d/aetherflow-peer-media-2-transcode.exports");
    let text_same = fs::read_to_string(&export_file).unwrap();
    assert!(text_same.contains("/var/cache/jellyfin 10.231.0.2("));
    assert!(!text_same.contains("/var/cache/jellyfin/af-tmp"));
    assert!(!text_same.contains("/var/cache/jellyfin/transcodes"));

    // 3. End-to-end ExportTranscodeDirs with differing st_dev keeps separate-FS child export!
    let mut dev_map = HashMap::new();
    dev_map.insert("/var/cache/jellyfin".to_string(), 1001);
    dev_map.insert("/var/cache/jellyfin/af-tmp".to_string(), 1001);
    dev_map.insert("/var/cache/jellyfin/transcodes".to_string(), 2002);
    let mgr_diff = fx.manager().with_st_dev_overrides(dev_map);

    let rep_diff = mgr_diff
        .export_transcode_dirs("media-2", "10.231.0.2", 108, 114, &all_three)
        .await
        .unwrap();
    assert!(rep_diff.changed);
    let text_diff = fs::read_to_string(&export_file).unwrap();
    assert!(text_diff.contains("/var/cache/jellyfin 10.231.0.2("));
    assert!(text_diff.contains("/var/cache/jellyfin/transcodes 10.231.0.2("));
    assert!(!text_diff.contains("/var/cache/jellyfin/af-tmp"));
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

#[tokio::test]
async fn slow_systemctl_mount_start_does_not_starve_concurrent_inspect_cleanup_or_sibling_mount() {
    struct BlockingMountRunner {
        blocked_unit: String,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }

    impl CommandRunner for BlockingMountRunner {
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
            let is_target = program == "systemctl"
                && args.len() == 2
                && args[0] == "start"
                && args[1] == self.blocked_unit;
            let entered = Arc::clone(&self.entered);
            let release = Arc::clone(&self.release);
            Box::pin(async move {
                if is_target {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(CommandOutput {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
        }
    }

    let fx = TranscodeFixture::new();
    let tc_dir = fx.create_dir("/var/cache/jellyfin/transcodes");
    fx.create_dir("/srv/media/movies");
    let jf_dropin_dir = fx.create_dir("/etc/systemd/system/jellyfin.service.d");
    fs::write(
        jf_dropin_dir.join(JELLYFIN_TRANSCODE_DROPIN_NAME),
        format!(
            "{PEER_MANAGED_HEADER}\n[Service]\nSupplementaryGroups=af-transcode\nEnvironment=JELLYFIN_FFMPEG=/usr/lib/aetherflow/transcode/ffmpeg\n"
        ),
    )
    .unwrap();
    let parity_name = ".af-parity-0123456789abcdef0123456789abcdef.ts";
    fs::write(tc_dir.join(parity_name), b"mpegts").unwrap();

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let runner = Arc::new(BlockingMountRunner {
        blocked_unit: "var-cache-jellyfin-transcodes.mount".to_string(),
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
    });

    let mut cfg = fx.config();
    cfg.lock_timeout = Duration::from_millis(120);
    let mgr = Arc::new(PeerTranscodeManager::new(cfg, runner).unwrap());

    let mgr_mount = Arc::clone(&mgr);
    let mount_task = tokio::spawn(async move {
        mgr_mount
            .mount_transcode_dirs(
                "seedbox-1",
                "10.231.0.1",
                &["/var/cache/jellyfin/transcodes".to_string()],
            )
            .await
    });

    // Wait until `systemctl start var-cache-jellyfin-transcodes.mount` is actively blocked.
    entered.notified().await;

    // Concurrent InspectJellyfinPaths, CleanupParityFile, and sibling BindMedia MUST succeed
    // without hitting 503 Busy while the slow mount start is in flight!
    let inspected = mgr.inspect_jellyfin_paths().await.unwrap();
    assert_eq!(
        inspected.transcoding_temp_path,
        DEFAULT_JELLYFIN_TRANSCODE_DIR
    );

    let parity = mgr
        .cleanup_parity_file("/var/cache/jellyfin/transcodes", parity_name)
        .await
        .unwrap();
    assert!(parity.removed);

    let sibling = mgr
        .bind_media_with_link(
            "/srv/media/movies",
            "/mnt/af-peers/seedbox-1/movies",
            false,
            Some("seedbox-1"),
        )
        .await
        .unwrap();
    assert!(sibling.changed);

    // Concurrent operation targeting the SAME unit MUST serialize and return Busy on timeout.
    let same_unit_err = mgr
        .remove_transcode_mounts("seedbox-1", &["/var/cache/jellyfin/transcodes".to_string()])
        .await
        .unwrap_err();
    assert!(
        same_unit_err.is_busy(),
        "expected Busy for conflicting operation on the same mount unit, got {same_unit_err:?}"
    );

    release.notify_one();
    let mount_rep = mount_task.await.unwrap().unwrap();
    assert!(mount_rep.changed);
}

#[tokio::test]
async fn schedule_api_restart_debounces_deterministically_and_resets_failed_unit() {
    let fx = TranscodeFixture::new();
    let mgr = Arc::new(fx.manager());

    // 1. When already active/queued, ScheduleApiRestart coalesces without invoking systemd-run.
    fx.runner.clear_calls();
    fx.runner.push_rule(|prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(
            args,
            &[
                "is-active".to_string(),
                format!("{TRANSCODE_API_RESTART_UNIT}.timer"),
                format!("{TRANSCODE_API_RESTART_UNIT}.service"),
            ]
        );
        Ok(CommandOutput {
            exit_code: 3,
            stdout: "active\ninactive\n".to_string(),
            stderr: String::new(),
        })
    });
    let debounced = mgr.schedule_api_restart().await.unwrap();
    assert!(!debounced.changed);
    assert_eq!(debounced.units[1], TRANSCODE_API_RESTART_UNIT);
    assert_eq!(fx.runner.calls().len(), 1);

    // 2. When previously failed, ScheduleApiRestart resets failed state before scheduling.
    fx.runner.clear_calls();
    fx.runner.push_rule(|prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(args[0], "is-active");
        Ok(CommandOutput {
            exit_code: 3,
            stdout: "inactive\nfailed\n".to_string(),
            stderr: String::new(),
        })
    });
    fx.runner.push_rule(|prog, args| {
        assert_eq!(prog, "systemctl");
        assert_eq!(
            args,
            &[
                "reset-failed".to_string(),
                format!("{TRANSCODE_API_RESTART_UNIT}.timer"),
                format!("{TRANSCODE_API_RESTART_UNIT}.service"),
            ]
        );
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    });
    let scheduled = mgr.schedule_api_restart().await.unwrap();
    assert!(scheduled.changed);
    let calls = fx.runner.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[1].args[0], "reset-failed");
    assert_eq!(calls[2].program, "systemd-run");
    assert!(calls[2]
        .args
        .contains(&format!("--unit={TRANSCODE_API_RESTART_UNIT}")));

    // 3. Concurrent calls coalesce cleanly under the deterministic unit lock into 1 systemd-run.
    struct StatefulRestartRunner {
        active: Mutex<bool>,
        systemd_run_count: Mutex<usize>,
    }

    impl CommandRunner for StatefulRestartRunner {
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
            let program = program.to_string();
            let args = args.to_vec();
            Box::pin(async move {
                if program == "systemctl" && args.first().map(String::as_str) == Some("is-active") {
                    let is_active = *self.active.lock().unwrap();
                    return Ok(CommandOutput {
                        exit_code: if is_active { 0 } else { 3 },
                        stdout: if is_active {
                            "active\ninactive\n".to_string()
                        } else {
                            "inactive\ninactive\n".to_string()
                        },
                        stderr: String::new(),
                    });
                }
                if program == "systemd-run" {
                    // Brief yield to maximize overlap between concurrent callers.
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    *self.active.lock().unwrap() = true;
                    *self.systemd_run_count.lock().unwrap() += 1;
                }
                Ok(CommandOutput {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
        }
    }

    let stateful_runner = Arc::new(StatefulRestartRunner {
        active: Mutex::new(false),
        systemd_run_count: Mutex::new(0),
    });
    let mgr_conc =
        Arc::new(PeerTranscodeManager::new(fx.config(), stateful_runner.clone()).unwrap());
    let (r1, r2, r3) = tokio::join!(
        mgr_conc.schedule_api_restart(),
        mgr_conc.schedule_api_restart(),
        mgr_conc.schedule_api_restart()
    );
    let results = [r1.unwrap(), r2.unwrap(), r3.unwrap()];
    assert_eq!(results.iter().filter(|r| r.changed).count(), 1);
    assert_eq!(results.iter().filter(|r| !r.changed).count(), 2);
    assert_eq!(*stateful_runner.systemd_run_count.lock().unwrap(), 1);
}

// ─────────────────────────────────────────────────────────────────────────────
// Issue #14: Jellyfin must really run the shim, and the jellyfin user must be able to execute it.
// ─────────────────────────────────────────────────────────────────────────────

fn nul_joined(items: &[&str]) -> Vec<u8> {
    items.iter().flat_map(|i| i.bytes().chain([0])).collect()
}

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
async fn ensure_transcode_env_file_migrates_legacy_and_detects_jellyfin_unreadable_cases() {
    let fx = TranscodeFixture::new();
    let legacy_env = fx.root.join("etc/aetherflow/transcode.env");
    fs::create_dir_all(legacy_env.parent().unwrap()).unwrap();
    fs::set_permissions(
        legacy_env.parent().unwrap(),
        fs::Permissions::from_mode(0o750),
    )
    .unwrap();
    let legacy_body = "# Legacy config\nAF_TRANSCODE_WORKER_MAX_JOBS=16\n";
    fs::write(&legacy_env, legacy_body).unwrap();
    fs::set_permissions(&legacy_env, fs::Permissions::from_mode(0o640)).unwrap();

    // Use a distinct synthetic jellyfin UID sharing our primary GID so mode 0640 is group-readable
    // by `jellyfin` without running the test as root, and `uid+1, gid+1` models wrong-group access!
    let my_uid = unsafe { libc::geteuid() };
    let my_gid = unsafe { libc::getegid() };

    let mut cfg = fx.config();
    cfg.jellyfin_identity_override = Some((my_uid.saturating_add(1), my_gid));
    let mgr = PeerTranscodeManager::new(cfg, fx.runner.clone()).unwrap();

    assert!(mgr.ensure_transcode_env_file().unwrap());
    let new_env = fx.root.join("etc/aetherflow-transcode/transcode.env");
    assert_eq!(fs::read_to_string(&new_env).unwrap(), legacy_body);
    assert_eq!(fs::read_to_string(&legacy_env).unwrap(), legacy_body);
    assert_eq!(
        fs::metadata(new_env.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    assert_eq!(
        fs::metadata(&new_env).unwrap().permissions().mode() & 0o777,
        0o640
    );

    // Second call never overwrites newer edits.
    fs::write(&new_env, "# New config\nAF_TRANSCODE_WORKER_MAX_JOBS=8\n").unwrap();
    assert!(!mgr.ensure_transcode_env_file().unwrap());
    assert_eq!(
        fs::read_to_string(&new_env).unwrap(),
        "# New config\nAF_TRANSCODE_WORKER_MAX_JOBS=8\n"
    );

    mgr.install_worker_unit().await.unwrap();
    let healthy = mgr.inspect_jellyfin_paths().await.unwrap();
    assert_eq!(
        healthy.transcode_env_path.as_deref(),
        Some("/etc/aetherflow-transcode/transcode.env")
    );
    assert_eq!(healthy.transcode_env_access_issue, None);

    // 0600 file owned by another user is unreadable by jellyfin.
    fs::set_permissions(&new_env, fs::Permissions::from_mode(0o600)).unwrap();
    let mode_600 = mgr.inspect_jellyfin_paths().await.unwrap();
    assert!(mode_600
        .transcode_env_access_issue
        .as_deref()
        .is_some_and(|s| s.contains("cannot read")));

    // 0666 world-writable file is flagged insecure.
    fs::set_permissions(&new_env, fs::Permissions::from_mode(0o666)).unwrap();
    let mode_666 = mgr.inspect_jellyfin_paths().await.unwrap();
    assert!(mode_666
        .transcode_env_access_issue
        .as_deref()
        .is_some_and(|s| s.contains("world-writable")));
    fs::set_permissions(&new_env, fs::Permissions::from_mode(0o640)).unwrap();

    // Unsearchable parent directory (0700) is flagged cleanly.
    fs::set_permissions(new_env.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    let unsearchable = mgr.inspect_jellyfin_paths().await.unwrap();
    assert!(unsearchable
        .transcode_env_access_issue
        .as_deref()
        .is_some_and(|s| s.contains("cannot enter")));
    fs::set_permissions(new_env.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();

    // Wrong GID + unmigrated legacy worker unit (0750 /etc/aetherflow owned by aetherflow) is caught!
    let mut legacy_cfg = fx.config();
    legacy_cfg.jellyfin_identity_override =
        Some((my_uid.saturating_add(1), my_gid.saturating_add(1)));
    let legacy_mgr = PeerTranscodeManager::new(legacy_cfg, fx.runner.clone()).unwrap();
    fs::write(
        fx.root.join("etc/systemd/system/af-transcode-worker.service"),
        format!(
            "{PEER_MANAGED_HEADER}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\nExecStart=/opt/AetherFlow/current/bin/af-transcode worker\n"
        ),
    )
    .unwrap();
    let legacy_inspect = legacy_mgr.inspect_jellyfin_paths().await.unwrap();
    assert_eq!(
        legacy_inspect.transcode_env_path.as_deref(),
        Some("/etc/aetherflow/transcode.env")
    );
    assert!(legacy_inspect
        .transcode_env_access_issue
        .as_deref()
        .is_some_and(|s| s.contains("cannot enter") && s.contains("/etc/aetherflow")));
}

#[tokio::test]
async fn inspect_and_restart_jellyfin_if_idle_respects_children_and_install_worker_uses_current() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager_with_shim().await;
    mgr.enable_jellyfin().await.unwrap();

    // Simulate Jellyfin still running the stock ffmpeg after an offline self-update of the drop-in.
    fx.set_jellyfin_process(
        &[
            "/usr/bin/jellyfin",
            "--ffmpeg=/usr/lib/jellyfin-ffmpeg/ffmpeg",
        ],
        &[],
    );
    let inspect_pending = mgr.inspect_jellyfin_paths().await.unwrap();
    assert!(inspect_pending.jellyfin_restart_required);

    // 1. Active ffmpeg child in /proc defers restart cleanly without calling systemctl restart.
    let child_pid = FIXTURE_JELLYFIN_PID + 77;
    let child_proc = fx.root.join("proc").join(child_pid.to_string());
    fs::create_dir_all(&child_proc).unwrap();
    fs::write(
        child_proc.join("stat"),
        format!("{child_pid} (ffmpeg) S {FIXTURE_JELLYFIN_PID} 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0"),
    )
    .unwrap();
    fx.runner.clear_calls();
    let deferred = mgr.restart_jellyfin_if_idle().await.unwrap();
    assert!(!deferred.changed);
    assert!(deferred.detail.contains("active ffmpeg child"));
    assert!(
        !fx.runner
            .calls()
            .iter()
            .any(|c| c.program == "systemctl"
                && c.args.first().map(String::as_str) == Some("restart"))
    );

    // 2. Once child exits, restart_jellyfin_if_idle restarts jellyfin and verifies the shim.
    fs::remove_dir_all(&child_proc).unwrap();
    let ok = || {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    };
    let main_pid_ok = || {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: format!("{FIXTURE_JELLYFIN_PID}\n"),
            stderr: String::new(),
        })
    };
    let proc_dir = fx.root.join("proc").join(FIXTURE_JELLYFIN_PID.to_string());
    let restart_proc = proc_dir.clone();
    fx.runner.clear_calls();
    fx.runner.push_rule(move |_, _| main_pid_ok()); // 1. jellyfin_main_pid()
    fx.runner.push_rule(move |_, _| main_pid_ok()); // 2. jellyfin_running_ffmpeg()
    fx.runner.push_rule(move |_, _| ok()); // 3. setpriv (verify_shim_runs_as_jellyfin)
    fx.runner.push_rule(move |_, _| ok()); // 4. systemctl daemon-reload
    fx.runner.push_rule(move |_, _| {
        fs::write(
            restart_proc.join("cmdline"),
            nul_joined(&[
                "/usr/bin/jellyfin",
                "--ffmpeg=/usr/lib/aetherflow/transcode/ffmpeg",
            ]),
        )
        .unwrap();
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    }); // 5. systemctl restart jellyfin.service
    fx.runner.push_rule(move |_, _| main_pid_ok()); // 6. verify_jellyfin_uses_shim()
    let restarted = mgr.restart_jellyfin_if_idle().await.unwrap();
    assert!(restarted.changed, "expected changed, got: {restarted:?}");

    // 3. Re-running when already using the shim is a no-op.
    let noop = mgr.restart_jellyfin_if_idle().await.unwrap();
    assert!(!noop.changed);

    // 4. stable_worker_exec_binary_path rewrites releases/<epoch>/bin/af-transcode -> current/bin/af-transcode.
    let rel_dir = fx.root.join("opt/AetherFlow/releases/1700000001/bin");
    fs::create_dir_all(&rel_dir).unwrap();
    let rel_bin = rel_dir.join("af-transcode");
    fs::write(&rel_bin, b"#!/bin/sh\necho rel\n").unwrap();
    fs::set_permissions(&rel_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let current_link = fx.root.join("opt/AetherFlow/current");
    let _ = fs::remove_dir_all(&current_link);
    symlink(rel_dir.parent().unwrap(), &current_link).unwrap();

    let mut prod_cfg = fx.config();
    prod_cfg.transcode_bin_override = None;
    let prod_mgr = PeerTranscodeManager::new(prod_cfg, fx.runner.clone()).unwrap();
    let rewritten = prod_mgr.stable_worker_exec_binary_path(&rel_bin);
    assert_eq!(rewritten, current_link.join("bin/af-transcode"));
}

#[test]
fn multi_app_wire_serde_mutating_timeout_and_decode_contracts() {
    let reqs = vec![
        (
            PeerTranscodeRequest::InspectAppPaths {
                app: TranscodeAppId::Jellyfin,
            },
            false,
            TRANSCODE_INSPECT_CLIENT_TIMEOUT,
        ),
        (
            PeerTranscodeRequest::InspectAllApps,
            false,
            TRANSCODE_INSPECT_CLIENT_TIMEOUT,
        ),
        (
            PeerTranscodeRequest::EnableApp {
                app: TranscodeAppId::Silo,
            },
            true,
            TRANSCODE_ENABLE_JELLYFIN_CLIENT_TIMEOUT,
        ),
        (
            PeerTranscodeRequest::DisableApp {
                app: TranscodeAppId::Silo,
            },
            true,
            TRANSCODE_DEFAULT_CLIENT_TIMEOUT,
        ),
        (
            PeerTranscodeRequest::RestartAppIfIdle {
                app: TranscodeAppId::Jellyfin,
            },
            true,
            TRANSCODE_ENABLE_JELLYFIN_CLIENT_TIMEOUT,
        ),
        (
            PeerTranscodeRequest::ExportAppTranscodeDirs {
                link_id: "peer-1".to_string(),
                tunnel_ip: "10.231.0.2".to_string(),
                entries: vec![TranscodeExportEntry {
                    path: "/var/cache/silo/transcode".to_string(),
                    uid: 109,
                    gid: 115,
                }],
            },
            true,
            TRANSCODE_DEFAULT_CLIENT_TIMEOUT,
        ),
    ];

    for (req, expected_mutating, expected_timeout) in reqs {
        assert_eq!(req.is_mutating(), expected_mutating, "req={req:?}");
        assert_eq!(
            client_timeout_for_request(&req),
            expected_timeout,
            "req={req:?}"
        );
        let encoded = serde_json::to_string(&req).expect("serialize request");
        let decoded: PeerTranscodeRequest =
            serde_json::from_str(&encoded).expect("deserialize request");
        assert_eq!(decoded, req);
    }

    let sample_jf = JellyfinTranscodePaths {
        transcoding_temp_path: DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string(),
        tmp_dir: DEFAULT_JELLYFIN_TMP_DIR.to_string(),
        cache_dir: DEFAULT_JELLYFIN_CACHE_DIR.to_string(),
        shim_path: DEFAULT_TRANSCODE_SHIM_PATH.to_string(),
        shim_installed: true,
        dropin_enabled: true,
        worker_unit_installed: false,
        worker_unit_active: false,
        jellyfin_uid: Some(108),
        jellyfin_gid: Some(114),
        jellyfin_running_ffmpeg: Some(DEFAULT_TRANSCODE_SHIM_PATH.to_string()),
        shim_access_issue: None,
        transcode_env_path: Some(DEFAULT_TRANSCODE_ENV_FILE.to_string()),
        transcode_env_access_issue: None,
        jellyfin_restart_required: false,
    };
    let app_paths = TranscodeAppPaths::from_jellyfin(sample_jf.clone(), true, true);
    assert_eq!(app_paths.app, TranscodeAppId::Jellyfin);
    assert!(app_paths.installed);
    assert!(app_paths.service_active);
    assert_eq!(app_paths.to_jellyfin_paths(), sample_jf);

    // Tagged wire decode for AppPaths and AppsInspection
    let app_wire = PeerTranscodeResponse::AppPaths(app_paths.clone())
        .serialize_wire_output()
        .unwrap();
    let decoded_app = decode_peer_transcode_response(
        &PeerTranscodeRequest::InspectAppPaths {
            app: TranscodeAppId::Jellyfin,
        },
        &app_wire,
    )
    .unwrap()
    .into_app_paths()
    .unwrap();
    assert_eq!(decoded_app, app_paths);

    // Mismatched variant rejected
    assert!(
        decode_peer_transcode_response(&PeerTranscodeRequest::InspectAllApps, &app_wire).is_err()
    );

    let inspection = TranscodeAppsInspection {
        apps: vec![app_paths.clone()],
    };
    assert_eq!(inspection.get(TranscodeAppId::Jellyfin), Some(&app_paths));
    assert_eq!(inspection.get(TranscodeAppId::Silo), None);

    let all_wire = PeerTranscodeResponse::AppsInspection(inspection.clone())
        .serialize_wire_output()
        .unwrap();
    let decoded_all =
        decode_peer_transcode_response(&PeerTranscodeRequest::InspectAllApps, &all_wire)
            .unwrap()
            .into_apps_inspection()
            .unwrap();
    assert_eq!(decoded_all, inspection);

    // Untagged fallback decode
    let untagged_all = serde_json::to_string(&inspection).unwrap();
    let decoded_untagged =
        decode_peer_transcode_response(&PeerTranscodeRequest::InspectAllApps, &untagged_all)
            .unwrap()
            .into_apps_inspection()
            .unwrap();
    assert_eq!(decoded_untagged, inspection);
}

#[tokio::test]
async fn unix_socket_roundtrip_multi_app_helpers_and_mixed_exports() {
    let _env_guard = ENV_TEST_MUTEX.lock().await;
    let fx = TranscodeFixture::new();
    fx.create_dir(DEFAULT_JELLYFIN_TRANSCODE_DIR);
    fx.create_dir(DEFAULT_SILO_TRANSCODE_DIR);
    let mgr = Arc::new(fx.manager());

    let sock_dir = PathBuf::from(format!(
        "/tmp/af-pt-ma-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    fs::create_dir_all(&sock_dir).expect("create short sock dir");
    fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o700)).expect("chmod sock dir");
    let sock_path = sock_dir.join("r.sock");
    let listener = tokio::net::UnixListener::bind(&sock_path).expect("bind test runner socket");
    let router = build_runner_router().layer(Extension(mgr));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let _ = serve_runner_connections(listener, router, async move {
            let _ = shutdown_rx.await;
        })
        .await;
    });

    let prev_sock = env::var_os("AETHERFLOW_RUNNER_SOCK");
    env::set_var("AETHERFLOW_RUNNER_SOCK", &sock_path);

    let result = std::panic::AssertUnwindSafe(async {
        // inspect_app_paths(Jellyfin) routes to existing Jellyfin inspection
        let jf = crate::inspect_app_paths(TranscodeAppId::Jellyfin)
            .await
            .expect("inspect jellyfin via app helper");
        assert_eq!(jf.app, TranscodeAppId::Jellyfin);
        assert!(jf.installed);
        assert_eq!(jf.transcoding_temp_path, DEFAULT_JELLYFIN_TRANSCODE_DIR);
        assert_eq!(jf.uid, Some(108));
        assert_eq!(jf.gid, Some(114));

        // inspect_app_paths(Silo) when Silo is not installed returns installed=false with defaults
        let silo = crate::inspect_app_paths(TranscodeAppId::Silo)
            .await
            .expect("inspect uninstalled silo must never error");
        assert_eq!(silo.app, TranscodeAppId::Silo);
        assert!(!silo.installed);
        assert!(!silo.service_active);
        assert_eq!(silo.transcoding_temp_path, DEFAULT_SILO_TRANSCODE_DIR);
        assert_eq!(silo.tmp_dir, DEFAULT_SILO_TMP_DIR);
        assert_eq!(silo.cache_dir, DEFAULT_SILO_CACHE_DIR);
        assert_eq!(silo.uid, None);
        assert_eq!(silo.gid, None);
        assert_eq!(silo.shim_access_issue, None);

        // inspect_all_apps returns ordered entries for every TranscodeAppId::ALL
        let all = crate::inspect_all_apps()
            .await
            .expect("inspect all apps via helper");
        assert_eq!(all.apps.len(), TranscodeAppId::ALL.len());
        assert_eq!(all.apps[0].app, TranscodeAppId::Jellyfin);
        assert_eq!(all.apps[1].app, TranscodeAppId::Silo);
        assert!(all.apps[0].installed);
        assert!(!all.apps[1].installed);

        // Enabling uninstalled Silo returns typed NotFound preserved over Unix socket
        let enable_missing = crate::enable_app(TranscodeAppId::Silo).await.unwrap_err();
        assert!(
            enable_missing.is_not_found(),
            "expected NotFound for missing silo user, got {enable_missing:?}"
        );
        assert_eq!(enable_missing.http_status(), StatusCode::NOT_FOUND);

        // Disabling / idle-restarting absent Silo are clean no-ops
        assert!(
            !crate::disable_app(TranscodeAppId::Silo)
                .await
                .unwrap()
                .changed
        );
        assert!(
            !crate::restart_app_if_idle(TranscodeAppId::Silo)
                .await
                .unwrap()
                .changed
        );

        // Exporting an uninstalled app's directory (Silo) is rejected by the S-01 allowlist
        let uninstalled_export_err = crate::export_app_transcode_dirs(
            "media-ma",
            "10.231.0.2",
            vec![
                TranscodeExportEntry {
                    path: DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string(),
                    uid: 108,
                    gid: 114,
                },
                TranscodeExportEntry {
                    path: DEFAULT_SILO_TRANSCODE_DIR.to_string(),
                    uid: 109,
                    gid: 115,
                },
            ],
        )
        .await
        .unwrap_err();
        assert!(uninstalled_export_err.is_invalid_input());
        assert_eq!(
            uninstalled_export_err.http_status(),
            StatusCode::BAD_REQUEST
        );

        // Exporting installed Jellyfin's directory with matching service account succeeds over Unix socket
        let jf_export = crate::export_app_transcode_dirs(
            "media-ma",
            "10.231.0.2",
            vec![TranscodeExportEntry {
                path: DEFAULT_JELLYFIN_TRANSCODE_DIR.to_string(),
                uid: 108,
                gid: 114,
            }],
        )
        .await
        .expect("installed jellyfin export should succeed");
        assert!(jf_export.changed);
        let export_text = fs::read_to_string(
            fx.root
                .join("etc/exports.d/aetherflow-peer-media-ma-transcode.exports"),
        )
        .expect("read export file");
        assert!(export_text.contains(
            "/var/cache/jellyfin/transcodes 10.231.0.2(rw,all_squash,anonuid=108,anongid=114,secure,no_subtree_check)\n"
        ));

        // NotSupported HTTP roundtrip contract stays preserved
        let ns = PeerTranscodeError::from_http_response(
            StatusCode::NOT_IMPLEMENTED,
            Some("not_supported"),
            "future app".to_string(),
        );
        assert!(ns.is_not_supported());

        // Empty entries rejected as InvalidInput
        let empty_err = crate::export_app_transcode_dirs("media-ma", "10.231.0.2", vec![])
            .await
            .unwrap_err();
        assert!(empty_err.is_invalid_input());
        assert_eq!(empty_err.http_status(), StatusCode::BAD_REQUEST);
    });
    let outcome = futures::FutureExt::catch_unwind(result).await;

    if let Some(prev) = prev_sock {
        env::set_var("AETHERFLOW_RUNNER_SOCK", prev);
    } else {
        env::remove_var("AETHERFLOW_RUNNER_SOCK");
    }
    let _ = shutdown_tx.send(());
    let _ = server.await;
    let _ = fs::remove_dir_all(&sock_dir);
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

#[tokio::test]
async fn silo_enable_inspect_disable_and_env_fallback_lifecycle() {
    let fx = TranscodeFixture::new();
    let my_uid = unsafe { libc::geteuid() };
    let my_gid = unsafe { libc::getegid() };

    // Silo-only host (NO jellyfin user installed!): install_shim + enable_app(Silo) must work!
    let mut cfg = fx.config();
    cfg.jellyfin_identity_override = None;
    cfg.silo_identity_override = Some((my_uid.saturating_add(2), my_gid.saturating_add(2)));
    // Set af-transcode GID to my_gid so non-root 0640 transcode.env is readable ONLY via
    // SupplementaryGroups=af-transcode (NOT via silo's primary gid).
    cfg.transcode_group_gid_override = Some(my_gid);
    let mgr = PeerTranscodeManager::new(cfg, fx.runner.clone()).unwrap();

    // Pre-create /etc/silo/silo.env WITHOUT SILO_FFMPEG_PATH and with custom mode 0640.
    let silo_etc = fx.create_dir("/etc/silo");
    let silo_env = silo_etc.join("silo.env");
    fs::write(
        &silo_env,
        "# Silo env\nSILO_TRANSCODE_DIR=/var/cache/silo/transcode\n",
    )
    .unwrap();
    fs::set_permissions(&silo_env, fs::Permissions::from_mode(0o640)).unwrap();

    // Uninstalled Jellyfin + installed Silo in InspectAllApps: never errors!
    let initial_all = mgr.inspect_all_apps().await.unwrap();
    assert_eq!(initial_all.apps.len(), 2);
    assert!(!initial_all.apps[0].installed);
    assert_eq!(initial_all.apps[0].shim_access_issue, None);
    assert!(initial_all.apps[1].installed);
    assert!(!initial_all.apps[1].dropin_enabled);
    assert_eq!(
        initial_all.apps[1].transcoding_temp_path,
        DEFAULT_SILO_TRANSCODE_DIR
    );

    // Install shim on Silo-only host (must NOT require jellyfin user!).
    let shim_rep = mgr.install_shim().await.unwrap();
    assert!(shim_rep.changed);

    // Start fake Silo process with shim in /proc/<pid>/environ so enable verification succeeds.
    fx.runner.set_silo_pid(Some(FIXTURE_SILO_PID));
    fx.set_silo_process(&[
        "SILO_FFMPEG_PATH=/usr/lib/aetherflow/transcode/ffmpeg",
        "TMPDIR=/var/cache/silo/af-tmp",
    ]);

    fx.runner.clear_calls();
    let enabled = mgr.enable_app(TranscodeAppId::Silo).await.unwrap();
    assert!(enabled.changed);

    // Verify /var/cache/silo/af-tmp (0750), tmpfiles conf, drop-in, and env file.
    let silo_tmp = fx.root.join("var/cache/silo/af-tmp");
    assert!(silo_tmp.is_dir());
    assert_eq!(
        fs::metadata(&silo_tmp).unwrap().permissions().mode() & 0o777,
        0o750
    );

    let silo_tmpfiles = fs::read_to_string(
        fx.root
            .join("etc/tmpfiles.d/aetherflow-transcode-silo.conf"),
    )
    .unwrap();
    assert!(silo_tmpfiles.starts_with(PEER_MANAGED_HEADER));
    assert!(silo_tmpfiles.contains("d /var/cache/silo/af-tmp 0750 silo silo -\n"));

    let silo_dropin = fs::read_to_string(
        fx.root
            .join("etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.conf"),
    )
    .unwrap();
    assert!(silo_dropin.starts_with(PEER_MANAGED_HEADER));
    assert!(silo_dropin.contains("SupplementaryGroups=af-transcode\n"));
    assert!(
        silo_dropin.contains("ReadWritePaths=-/run/aetherflow-transcode -/var/cache/silo/af-tmp\n")
    );
    let tc_env_pos = silo_dropin
        .find("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n")
        .expect("transcode.env line");
    let silo_env_pos = silo_dropin
        .find(
            "EnvironmentFile=-/etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.env\n",
        )
        .expect("silo dropin env line");
    assert!(tc_env_pos < silo_env_pos);
    assert!(!silo_dropin.contains("jellyfin"));

    let silo_dropin_env = fs::read_to_string(
        fx.root
            .join("etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.env"),
    )
    .unwrap();
    assert!(silo_dropin_env.starts_with(PEER_MANAGED_HEADER));
    assert!(silo_dropin_env.contains("SILO_FFMPEG_PATH=/usr/lib/aetherflow/transcode/ffmpeg\n"));
    assert!(silo_dropin_env.contains("TMPDIR=/var/cache/silo/af-tmp\n"));

    // Verify pre-flight setpriv ran as silo user.
    assert!(fx.runner.calls().iter().any(|c| {
        c.program == "setpriv"
            && c.args
                .contains(&format!("--reuid={}", my_uid.saturating_add(2)))
    }));

    // Inspect reports Silo enabled, active, shim_access_issue=None, and transcode.env readable
    // via SupplementaryGroups=af-transcode.
    let inspected = mgr.inspect_app_paths(TranscodeAppId::Silo).await.unwrap();
    assert!(inspected.installed);
    assert!(inspected.service_active);
    assert!(inspected.dropin_enabled);
    assert_eq!(
        inspected.running_ffmpeg.as_deref(),
        Some("/usr/lib/aetherflow/transcode/ffmpeg")
    );
    assert_eq!(inspected.shim_access_issue, None);
    assert_eq!(
        inspected.transcode_env_path.as_deref(),
        Some("/etc/aetherflow-transcode/transcode.env")
    );
    assert_eq!(inspected.transcode_env_access_issue, None);
    assert!(!inspected.restart_required);

    // Disable removes drop-in + env file + tmpfiles conf, appends fallback SILO_FFMPEG_PATH to
    // /etc/silo/silo.env preserving 0640 mode, and restarts af-silo.service.
    fx.runner.clear_calls();
    let disabled = mgr.disable_app(TranscodeAppId::Silo).await.unwrap();
    assert!(disabled.changed);
    assert!(!fx
        .root
        .join("etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.conf")
        .exists());
    assert!(!fx
        .root
        .join("etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.env")
        .exists());
    assert!(!fx
        .root
        .join("etc/tmpfiles.d/aetherflow-transcode-silo.conf")
        .exists());
    let updated_silo_env = fs::read_to_string(&silo_env).unwrap();
    assert!(updated_silo_env.contains("SILO_TRANSCODE_DIR=/var/cache/silo/transcode\n"));
    assert!(updated_silo_env.ends_with("SILO_FFMPEG_PATH=/usr/lib/jellyfin-ffmpeg/ffmpeg\n"));
    assert_eq!(
        fs::metadata(&silo_env).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(fx.runner.calls().iter().any(|c| c.program == "systemctl"
        && c.args == vec!["restart".to_string(), SILO_SERVICE_UNIT.to_string()]));

    // Re-enabling and disabling when /etc/silo/silo.env ALREADY defines SILO_FFMPEG_PATH must NOT
    // duplicate or overwrite that line.
    let custom_silo_env =
        "SILO_TRANSCODE_DIR=/var/cache/silo/transcode\nSILO_FFMPEG_PATH=/opt/custom/ffmpeg\n";
    fs::write(&silo_env, custom_silo_env).unwrap();
    mgr.enable_app(TranscodeAppId::Silo).await.unwrap();
    mgr.disable_app(TranscodeAppId::Silo).await.unwrap();
    assert_eq!(fs::read_to_string(&silo_env).unwrap(), custom_silo_env);

    // Enable rollback: if af-silo.service starts with stock ffmpeg instead of shim, roll back
    // drop-in, env file, and silo tmpfiles conf.
    fx.set_silo_process(&["SILO_FFMPEG_PATH=/usr/lib/jellyfin-ffmpeg/ffmpeg"]);
    let err = mgr.enable_app(TranscodeAppId::Silo).await.unwrap_err();
    assert!(err.is_conflict(), "expected Conflict, got {err:?}");
    assert!(!fx
        .root
        .join("etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.conf")
        .exists());
    assert!(!fx
        .root
        .join("etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.env")
        .exists());
    assert!(!fx
        .root
        .join("etc/tmpfiles.d/aetherflow-transcode-silo.conf")
        .exists());
}

#[tokio::test]
async fn silo_restart_if_idle_uses_cgroup_v2_and_proc_fallback_and_handles_deferred_disable() {
    let fx = TranscodeFixture::new();
    let mut cfg = fx.config();
    cfg.silo_identity_override = Some((FIXTURE_SILO_UID, FIXTURE_SILO_GID));
    let mgr = PeerTranscodeManager::new(cfg, fx.runner.clone()).unwrap();
    mgr.install_shim().await.unwrap();

    fx.runner.set_silo_pid(Some(FIXTURE_SILO_PID));
    fx.set_silo_process(&["SILO_FFMPEG_PATH=/usr/lib/aetherflow/transcode/ffmpeg"]);
    mgr.enable_app(TranscodeAppId::Silo).await.unwrap();

    // Case 1: Silo booted without SILO_FFMPEG_PATH in environ -> restart_required = true!
    fx.set_silo_process(&["SILO_TRANSCODE_DIR=/var/cache/silo/transcode"]);
    let pending_unset = mgr.inspect_app_paths(TranscodeAppId::Silo).await.unwrap();
    assert!(pending_unset.restart_required);

    // Case 2: Silo running with stock ffmpeg + reparented grandchild (ppid=1) in cgroup v2.
    fx.set_silo_process(&["SILO_FFMPEG_PATH=/usr/lib/jellyfin-ffmpeg/ffmpeg"]);
    let cg_dir = fx.create_dir("/sys/fs/cgroup/system.slice/af-silo.service");
    let grandchild_pid = FIXTURE_SILO_PID + 99;
    fs::write(
        cg_dir.join("cgroup.procs"),
        format!("{FIXTURE_SILO_PID}\n{grandchild_pid}\n"),
    )
    .unwrap();
    let grandchild_proc = fx.root.join("proc").join(grandchild_pid.to_string());
    fs::create_dir_all(&grandchild_proc).unwrap();
    // ppid=1 proves cgroup v2 detection works even for reparented grandchildren!
    fs::write(
        grandchild_proc.join("stat"),
        format!("{grandchild_pid} (ffmpeg) S 1 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0"),
    )
    .unwrap();

    fx.runner.clear_calls();
    let deferred = mgr.restart_app_if_idle(TranscodeAppId::Silo).await.unwrap();
    assert!(!deferred.changed);
    assert!(deferred.detail.contains("active ffmpeg"));
    assert!(
        !fx.runner
            .calls()
            .iter()
            .any(|c| c.program == "systemctl"
                && c.args.first().map(String::as_str) == Some("restart"))
    );

    // Also test /proc fallback when cgroup.procs is absent: direct child with ppid == FIXTURE_SILO_PID.
    fs::remove_file(cg_dir.join("cgroup.procs")).unwrap();
    fs::write(
        grandchild_proc.join("stat"),
        format!(
            "{grandchild_pid} (worker) S {FIXTURE_SILO_PID} 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0"
        ),
    )
    .unwrap();
    fs::write(
        grandchild_proc.join("cmdline"),
        nul_joined(&["/opt/AetherFlow/current/bin/af-transcode", "-i", "in.mkv"]),
    )
    .unwrap();
    fx.runner.clear_calls();
    let deferred_proc = mgr.restart_app_if_idle(TranscodeAppId::Silo).await.unwrap();
    assert!(!deferred_proc.changed);
    assert!(deferred_proc.detail.contains("active ffmpeg"));

    // Once child exits, restart_app_if_idle restarts af-silo.service and verifies shim.
    fs::remove_dir_all(&grandchild_proc).unwrap();
    let silo_proc_dir = fx.root.join("proc").join(FIXTURE_SILO_PID.to_string());
    let restart_proc = silo_proc_dir.clone();
    let ok = || {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    };
    let silo_pid_ok = || {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: format!("{FIXTURE_SILO_PID}\n"),
            stderr: String::new(),
        })
    };
    fx.runner.clear_calls();
    fx.runner.push_rule(move |_, _| silo_pid_ok()); // app_main_pid
    fx.runner.push_rule(move |_, _| silo_pid_ok()); // app_running_ffmpeg
    fx.runner.push_rule(move |_, _| ok()); // setpriv
    fx.runner.push_rule(move |_, _| ok()); // daemon-reload
    fx.runner.push_rule(move |_, _| {
        fs::write(
            restart_proc.join("environ"),
            nul_joined(&["SILO_FFMPEG_PATH=/usr/lib/aetherflow/transcode/ffmpeg"]),
        )
        .unwrap();
        ok()
    }); // restart af-silo.service
    fx.runner.push_rule(move |_, _| silo_pid_ok()); // verify_app_uses_shim
    let restarted = mgr.restart_app_if_idle(TranscodeAppId::Silo).await.unwrap();
    assert!(restarted.changed);
    assert!(fx.runner.calls().contains(&silo_shim_exec_call(&fx)));

    // Now test disable while busy: drop-in removed, restart deferred, inspect reports
    // restart_required=true, and restart_app_if_idle finishes the revert once idle.
    fs::create_dir_all(&grandchild_proc).unwrap();
    fs::write(
        grandchild_proc.join("stat"),
        format!("{grandchild_pid} (ffmpeg) S 1 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0"),
    )
    .unwrap();
    fs::write(
        cg_dir.join("cgroup.procs"),
        format!("{FIXTURE_SILO_PID}\n{grandchild_pid}\n"),
    )
    .unwrap();
    fx.runner.clear_calls();
    let disabled_busy = mgr.disable_app(TranscodeAppId::Silo).await.unwrap();
    assert!(disabled_busy.changed);
    assert!(disabled_busy.detail.contains("deferred"));
    assert!(
        !fx.runner
            .calls()
            .iter()
            .any(|c| c.program == "systemctl"
                && c.args.first().map(String::as_str) == Some("restart"))
    );

    let needs_revert = mgr.inspect_app_paths(TranscodeAppId::Silo).await.unwrap();
    assert!(!needs_revert.dropin_enabled);
    assert!(needs_revert.restart_required);

    // Clear cgroup active process -> restart_app_if_idle restarts af-silo.service to revert!
    fs::write(cg_dir.join("cgroup.procs"), format!("{FIXTURE_SILO_PID}\n")).unwrap();
    fx.runner.clear_calls();
    let reverted = mgr.restart_app_if_idle(TranscodeAppId::Silo).await.unwrap();
    assert!(reverted.changed);
    assert!(fx.runner.calls().iter().any(|c| c.program == "systemctl"
        && c.args == vec!["restart".to_string(), SILO_SERVICE_UNIT.to_string()]));
}

#[tokio::test]
async fn af_transcode_group_creation_migration_and_worker_fallback_user() {
    let fx = TranscodeFixture::new();
    let my_uid = unsafe { libc::geteuid() };
    let my_gid = unsafe { libc::getegid() };

    // 1. Missing af-transcode group triggers `groupadd --system --force af-transcode`.
    let mut cfg = fx.config();
    cfg.transcode_group_gid_override = None;
    let mgr_no_group = PeerTranscodeManager::new(cfg, fx.runner.clone()).unwrap();
    fx.runner.clear_calls();
    mgr_no_group.ensure_dispatcher_dir().await.unwrap();
    assert!(fx.runner.calls().iter().any(|c| {
        c.program == "groupadd" && c.args == vec!["--system", "--force", TRANSCODE_ACCESS_GROUP]
    }));

    // 2. Existing Jellyfin-only install migration: legacy API drop-in (SupplementaryGroups=jellyfin)
    //    and legacy Jellyfin drop-in (missing SupplementaryGroups=af-transcode) are migrated
    //    idempotently by EnsureDispatcherDir.
    let api_dir = fx.create_dir("/etc/systemd/system/aetherflow-api.service.d");
    fs::write(
        api_dir.join(API_TRANSCODE_DROPIN_NAME),
        format!(
            "{PEER_MANAGED_HEADER}\n[Service]\nEnvironmentFile=-/etc/aetherflow-transcode/transcode.env\nSupplementaryGroups=jellyfin\nReadWritePaths=-/run/aetherflow-transcode -/run/aetherflow-transcode-worker\n"
        ),
    )
    .unwrap();
    let jf_dir = fx.create_dir("/etc/systemd/system/jellyfin.service.d");
    fs::write(
        jf_dir.join(JELLYFIN_TRANSCODE_DROPIN_NAME),
        format!(
            "{PEER_MANAGED_HEADER}\n[Service]\nEnvironmentFile=-/etc/aetherflow-transcode/transcode.env\nEnvironmentFile=-/etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.env\nEnvironment=JELLYFIN_FFMPEG=/usr/lib/aetherflow/transcode/ffmpeg\nEnvironment=TMPDIR=/var/cache/jellyfin/af-tmp\n"
        ),
    )
    .unwrap();

    // Before migration, unmigrated Jellyfin drop-in cannot read 0640 root:af-transcode transcode.env.
    let mut mig_cfg = fx.config();
    mig_cfg.jellyfin_identity_override = Some((my_uid.saturating_add(1), my_gid.saturating_add(1)));
    mig_cfg.transcode_group_gid_override = Some(my_gid);
    let mgr_mig = PeerTranscodeManager::new(mig_cfg, fx.runner.clone()).unwrap();
    let before_mig = mgr_mig.inspect_jellyfin_paths().await.unwrap();
    assert!(before_mig
        .transcode_env_access_issue
        .as_deref()
        .is_some_and(|s| s.contains("cannot read")));

    let migrated = mgr_mig.ensure_dispatcher_dir().await.unwrap();
    assert!(migrated.changed);
    assert!(migrated.api_restart_required);
    let api_text = fs::read_to_string(api_dir.join(API_TRANSCODE_DROPIN_NAME)).unwrap();
    assert!(api_text.contains("SupplementaryGroups=af-transcode\n"));
    assert!(!api_text.contains("SupplementaryGroups=jellyfin"));
    let jf_text = fs::read_to_string(jf_dir.join(JELLYFIN_TRANSCODE_DROPIN_NAME)).unwrap();
    assert!(jf_text.contains("SupplementaryGroups=af-transcode\n"));

    // After migration, Jellyfin drop-in has SupplementaryGroups=af-transcode -> transcode.env readable!
    let after_mig = mgr_mig.inspect_jellyfin_paths().await.unwrap();
    assert_eq!(after_mig.transcode_env_access_issue, None);

    // 3. Worker unit on a Silo-only worker (NO jellyfin account): creates fallback system user
    //    `af-transcode` (nologin, no home) and renders User=af-transcode Group=af-transcode.
    let fx_silo_worker = TranscodeFixture::new();
    let mut silo_worker_cfg = fx_silo_worker.config();
    silo_worker_cfg.jellyfin_identity_override = None;
    silo_worker_cfg.transcode_worker_user_override = None;
    let mgr_silo_worker =
        PeerTranscodeManager::new(silo_worker_cfg, fx_silo_worker.runner.clone()).unwrap();
    fx_silo_worker.runner.clear_calls();
    let worker_rep = mgr_silo_worker.install_worker_unit().await.unwrap();
    assert!(worker_rep.changed);
    assert!(fx_silo_worker.runner.calls().iter().any(|c| {
        c.program == "useradd"
            && c.args
                == vec![
                    "--system",
                    "--gid",
                    TRANSCODE_ACCESS_GROUP,
                    "--no-create-home",
                    "--home-dir",
                    "/nonexistent",
                    "--shell",
                    "/usr/sbin/nologin",
                    TRANSCODE_WORKER_FALLBACK_USER,
                ]
    }));
    let worker_unit = fs::read_to_string(
        fx_silo_worker
            .root
            .join("etc/systemd/system/af-transcode-worker.service"),
    )
    .unwrap();
    assert!(worker_unit.contains("User=af-transcode\n"));
    assert!(worker_unit.contains("Group=af-transcode\n"));
    assert!(worker_unit.contains("SupplementaryGroups=render video af-transcode\n"));
    assert!(worker_unit.contains("PrivateNetwork=yes\n"));
    assert!(worker_unit.contains("RestrictAddressFamilies=AF_UNIX\n"));
    assert!(worker_unit.contains(
        "ReadWritePaths=-/run/aetherflow-transcode-worker -/var/cache/jellyfin -/var/cache/silo\n"
    ));
    assert!(!worker_unit.contains("User=jellyfin"));
    assert!(!worker_unit.contains("Group=jellyfin"));
    assert!(!worker_unit.contains("SupplementaryGroups=render video af-transcode jellyfin"));
}

#[tokio::test]
async fn export_app_transcode_dirs_renders_per_entry_squash_and_prunes_same_identity_same_dev() {
    let fx = TranscodeFixture::new();
    fx.create_dir("/var/cache/jellyfin");
    fx.create_dir("/var/cache/jellyfin/transcodes");
    fx.create_dir("/var/cache/jellyfin/af-tmp");
    fx.create_dir("/var/cache/silo/transcode");
    fx.create_dir("/var/cache/silo/af-tmp");

    let mut st_devs = HashMap::new();
    st_devs.insert("/var/cache/jellyfin".to_string(), 10);
    st_devs.insert("/var/cache/jellyfin/transcodes".to_string(), 10); // same dev + same uid/gid -> pruned
    st_devs.insert("/var/cache/jellyfin/af-tmp".to_string(), 20); // distinct dev -> kept
    st_devs.insert("/var/cache/silo/transcode".to_string(), 10);
    st_devs.insert("/var/cache/silo/af-tmp".to_string(), 10);

    let mut cfg = fx.config();
    cfg.silo_identity_override = Some((FIXTURE_SILO_UID, FIXTURE_SILO_GID));
    let mgr = PeerTranscodeManager::new(cfg, fx.runner.clone())
        .unwrap()
        .with_st_dev_overrides(st_devs);
    let rep = mgr
        .export_app_transcode_dirs(
            "dual-1",
            "10.231.0.4",
            &[
                TranscodeExportEntry {
                    path: "/var/cache/jellyfin".to_string(),
                    uid: 108,
                    gid: 114,
                },
                TranscodeExportEntry {
                    path: "/var/cache/jellyfin/transcodes".to_string(),
                    uid: 108,
                    gid: 114,
                },
                TranscodeExportEntry {
                    path: "/var/cache/jellyfin/af-tmp".to_string(),
                    uid: 108,
                    gid: 114,
                },
                TranscodeExportEntry {
                    path: "/var/cache/silo/transcode".to_string(),
                    uid: 109,
                    gid: 115,
                },
                TranscodeExportEntry {
                    path: "/var/cache/silo/af-tmp".to_string(),
                    uid: 109,
                    gid: 115,
                },
            ],
        )
        .await
        .unwrap();
    assert!(rep.changed);

    let text = fs::read_to_string(
        fx.root
            .join("etc/exports.d/aetherflow-peer-dual-1-transcode.exports"),
    )
    .unwrap();
    assert!(text.contains(
        "/var/cache/jellyfin 10.231.0.4(rw,all_squash,anonuid=108,anongid=114,secure,no_subtree_check)\n"
    ));
    assert!(!text.contains("/var/cache/jellyfin/transcodes "));
    assert!(text.contains(
        "/var/cache/jellyfin/af-tmp 10.231.0.4(rw,all_squash,anonuid=108,anongid=114,secure,no_subtree_check)\n"
    ));
    assert!(text.contains(
        "/var/cache/silo/transcode 10.231.0.4(rw,all_squash,anonuid=109,anongid=115,secure,no_subtree_check)\n"
    ));
    assert!(text.contains(
        "/var/cache/silo/af-tmp 10.231.0.4(rw,all_squash,anonuid=109,anongid=115,secure,no_subtree_check)\n"
    ));

    // Pruner preserves child with DIFFERENT (uid, gid) even on same st_dev.
    let diff_id = prune_same_device_descendant_export_entries(&[
        (
            TranscodeExportEntry {
                path: "/var/cache/silo".to_string(),
                uid: 109,
                gid: 115,
            },
            42,
        ),
        (
            TranscodeExportEntry {
                path: "/var/cache/silo/transcode".to_string(),
                uid: 110,
                gid: 116,
            },
            42,
        ),
    ]);
    assert_eq!(diff_id.len(), 2);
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
async fn cleanup_parity_file_scoped_to_enabled_apps_only() {
    let fx = TranscodeFixture::new();
    let jf_tc = fx.create_dir("/var/cache/jellyfin/transcodes");
    let silo_custom_tc = fx.create_dir("/srv/silo-custom-tc");
    let unrelated = fx.create_dir("/srv/unrelated");
    let silo_etc = fx.create_dir("/etc/silo");
    fs::write(
        silo_etc.join("silo.env"),
        "SILO_TRANSCODE_DIR=/srv/silo-custom-tc\n",
    )
    .unwrap();

    let parity_name = ".af-parity-0123456789abcdef0123456789abcdef.ts";
    fs::write(jf_tc.join(parity_name), b"jf-bytes").unwrap();
    fs::write(silo_custom_tc.join(parity_name), b"silo-bytes").unwrap();
    fs::write(unrelated.join(parity_name), b"bad-bytes").unwrap();

    // 1. Pre-enable with ONLY Jellyfin installed: Jellyfin accepted (mirroring build_app_export_entries),
    //    uninstalled Silo and unrelated dirs rejected.
    let jf_only_mgr = fx.manager();
    assert!(jf_only_mgr
        .cleanup_parity_file("/srv/silo-custom-tc", parity_name)
        .await
        .unwrap_err()
        .is_invalid_input());
    assert!(jf_only_mgr
        .cleanup_parity_file("/srv/unrelated", parity_name)
        .await
        .unwrap_err()
        .is_invalid_input());
    let pre_enable_jf = jf_only_mgr
        .cleanup_parity_file("/var/cache/jellyfin/transcodes", parity_name)
        .await
        .unwrap();
    assert!(pre_enable_jf.removed);
    assert_eq!(pre_enable_jf.size_bytes, 8);

    // Re-create Jellyfin parity file and install both Jellyfin + Silo.
    fs::write(jf_tc.join(parity_name), b"jf-bytes").unwrap();
    let mut cfg = fx.config();
    cfg.silo_identity_override = Some((FIXTURE_SILO_UID, FIXTURE_SILO_GID));
    let mgr = PeerTranscodeManager::new(cfg, fx.runner.clone()).unwrap();
    mgr.install_shim().await.unwrap();

    // 2. Neither app enabled, both installed -> both accepted for pre-enable parity tests,
    //    unrelated still rejected.
    assert!(mgr
        .cleanup_parity_file("/srv/unrelated", parity_name)
        .await
        .unwrap_err()
        .is_invalid_input());
    let pre_enable_silo = mgr
        .cleanup_parity_file("/srv/silo-custom-tc", parity_name)
        .await
        .unwrap();
    assert!(pre_enable_silo.removed);
    assert_eq!(pre_enable_silo.size_bytes, 10);
    fs::write(silo_custom_tc.join(parity_name), b"silo-bytes").unwrap();

    // 3. Enable ONLY Silo -> Silo custom dir allowed, Jellyfin now rejected!
    fx.runner.set_silo_pid(Some(FIXTURE_SILO_PID));
    fx.set_silo_process(&["SILO_FFMPEG_PATH=/usr/lib/aetherflow/transcode/ffmpeg"]);
    mgr.enable_app(TranscodeAppId::Silo).await.unwrap();

    assert!(mgr
        .cleanup_parity_file("/var/cache/jellyfin/transcodes", parity_name)
        .await
        .unwrap_err()
        .is_invalid_input());
    let silo_rep = mgr
        .cleanup_parity_file("/srv/silo-custom-tc", parity_name)
        .await
        .unwrap();
    assert!(silo_rep.removed);
    assert_eq!(silo_rep.size_bytes, 10);

    // 4. Enable Jellyfin too -> Jellyfin now allowed as well!
    mgr.enable_app(TranscodeAppId::Jellyfin).await.unwrap();
    let jf_rep = mgr
        .cleanup_parity_file("/var/cache/jellyfin/transcodes", parity_name)
        .await
        .unwrap();
    assert!(jf_rep.removed);
    assert_eq!(jf_rep.size_bytes, 8);
}

#[tokio::test]
async fn validate_marker_dir_allows_aetherflow_owned_ancestor_while_requiring_expected_leaf_owner()
{
    let fx = TranscodeFixture::new();
    let my_uid = unsafe { libc::geteuid() };
    let my_gid = unsafe { libc::getegid() };

    let af_data = fx.create_dir("/var/lib/aetherflow");
    fs::set_permissions(&af_data, fs::Permissions::from_mode(0o750)).unwrap();

    // Simulate production ownership split between leaf (owned by expected_uid = my_uid) and
    // ancestor directories ('/' owned by uid 0 = simulated aetherflow_uid):
    // Before L-01 fix, validate_marker_dir called dir.verify_owners(&[my_uid]), failing on
    // root-owned ancestors before reaching the [expected_uid, aetherflow_uid] ancestor check.
    let mut cfg_ok = fx.config();
    cfg_ok.expected_uid = Some(my_uid);
    cfg_ok.aetherflow_identity_override = Some((0, 0));
    let mgr_ok = PeerTranscodeManager::new(cfg_ok, fx.runner.clone()).unwrap();

    // Creating and reopening the marker dir both succeed with mixed [expected_uid, aetherflow_uid] ancestors.
    let created = mgr_ok.ensure_marker_dir();
    assert!(
        created.is_ok(),
        "ensure_marker_dir should allow aetherflow-owned ancestor: {:?}",
        created.err()
    );
    let marker_dir_path = fx.root.join("var/lib/aetherflow/peer-transcode");
    assert!(marker_dir_path.is_dir());
    let reopened = mgr_ok.open_existing_marker_dir();
    assert!(
        reopened.as_ref().is_ok_and(Option::is_some),
        "open_existing_marker_dir should allow aetherflow-owned ancestor: {:?}",
        reopened.err()
    );

    // Untrusted ancestor owner (0 not in [my_uid, my_uid + 1]) is still rejected!
    let mut cfg_bad_anc = fx.config();
    cfg_bad_anc.expected_uid = Some(my_uid);
    cfg_bad_anc.aetherflow_identity_override = Some((my_uid.saturating_add(1), my_gid));
    let mgr_bad_anc = PeerTranscodeManager::new(cfg_bad_anc, fx.runner.clone()).unwrap();
    if my_uid != 0 {
        let err = mgr_bad_anc
            .open_existing_marker_dir()
            .err()
            .expect("expected error for untrusted ancestor owner");
        assert!(
            err.to_string().contains("unexpected ancestor owner"),
            "unexpected error: {err}"
        );
    }

    // Leaf owned by aetherflow (my_uid) instead of expected_uid (0) is rejected!
    let mut cfg_bad_leaf = fx.config();
    cfg_bad_leaf.expected_uid = Some(0);
    cfg_bad_leaf.aetherflow_identity_override = Some((my_uid, my_gid));
    let mgr_bad_leaf = PeerTranscodeManager::new(cfg_bad_leaf, fx.runner.clone()).unwrap();
    if my_uid != 0 {
        let err = mgr_bad_leaf
            .open_existing_marker_dir()
            .err()
            .expect("expected error for leaf owned by aetherflow instead of expected_uid");
        assert!(
            err.to_string().contains("expected uid 0"),
            "unexpected error: {err}"
        );
    }
}

#[tokio::test]
async fn restart_required_and_idle_restart_trigger_when_app_lacks_af_transcode_group() {
    let fx = TranscodeFixture::new();
    let mut cfg = fx.config();
    cfg.silo_identity_override = Some((FIXTURE_SILO_UID, FIXTURE_SILO_GID));
    let mgr = PeerTranscodeManager::new(cfg, fx.runner.clone()).unwrap();
    mgr.install_shim().await.unwrap();

    // 1. Jellyfin already running with shim path, but missing af-transcode in /proc/<pid>/status Groups:.
    mgr.enable_app(TranscodeAppId::Jellyfin).await.unwrap();
    let jf_proc = fx.root.join("proc").join(FIXTURE_JELLYFIN_PID.to_string());
    fs::write(
        jf_proc.join("status"),
        "Name:\tjellyfin\nGid:\t114\t114\t114\t114\nGroups:\t44 109 114 \n",
    )
    .unwrap();

    let jf_inspected = mgr
        .inspect_app_paths(TranscodeAppId::Jellyfin)
        .await
        .unwrap();
    assert!(jf_inspected.restart_required);
    let jf_legacy = mgr.inspect_jellyfin_paths().await.unwrap();
    assert!(jf_legacy.jellyfin_restart_required);

    let ok = || {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    };
    let jf_pid_ok = || {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: format!("{FIXTURE_JELLYFIN_PID}\n"),
            stderr: String::new(),
        })
    };
    let jf_proc_restart = jf_proc.clone();
    fx.runner.clear_calls();
    fx.runner.push_rule(move |_, _| jf_pid_ok()); // app_main_pid
    fx.runner.push_rule(move |_, _| jf_pid_ok()); // app_running_ffmpeg
    fx.runner.push_rule(move |_, _| ok()); // setpriv
    fx.runner.push_rule(move |_, _| ok()); // daemon-reload
    fx.runner.push_rule(move |_, _| {
        fs::write(
            jf_proc_restart.join("status"),
            format!(
                "Name:\tjellyfin\nGid:\t114\t114\t114\t114\nGroups:\t44 109 114 {FIXTURE_TRANSCODE_GID} \n"
            ),
        )
        .unwrap();
        ok()
    }); // restart jellyfin.service
    fx.runner.push_rule(move |_, _| jf_pid_ok()); // verify_app_uses_shim

    let jf_restarted = mgr
        .restart_app_if_idle(TranscodeAppId::Jellyfin)
        .await
        .unwrap();
    assert!(jf_restarted.changed);
    assert!(
        !mgr.inspect_app_paths(TranscodeAppId::Jellyfin)
            .await
            .unwrap()
            .restart_required
    );
    assert!(
        !mgr.inspect_jellyfin_paths()
            .await
            .unwrap()
            .jellyfin_restart_required
    );
    assert!(
        !mgr.restart_app_if_idle(TranscodeAppId::Jellyfin)
            .await
            .unwrap()
            .changed
    );

    // 2. Silo already running with shim path, but empty Groups: missing af-transcode.
    fx.runner.set_silo_pid(Some(FIXTURE_SILO_PID));
    fx.set_silo_process(&["SILO_FFMPEG_PATH=/usr/lib/aetherflow/transcode/ffmpeg"]);
    mgr.enable_app(TranscodeAppId::Silo).await.unwrap();
    let silo_proc = fx.root.join("proc").join(FIXTURE_SILO_PID.to_string());
    fs::write(
        silo_proc.join("status"),
        "Name:\tsilo\nGid:\t115\t115\t115\t115\nGroups:\t\n",
    )
    .unwrap();

    let silo_inspected = mgr.inspect_app_paths(TranscodeAppId::Silo).await.unwrap();
    assert!(silo_inspected.restart_required);

    // Active ffmpeg child in cgroup defers the group-adoption restart cleanly.
    let cg_dir = fx.create_dir("/sys/fs/cgroup/system.slice/af-silo.service");
    let child_pid = FIXTURE_SILO_PID + 88;
    fs::write(
        cg_dir.join("cgroup.procs"),
        format!("{FIXTURE_SILO_PID}\n{child_pid}\n"),
    )
    .unwrap();
    let child_proc = fx.root.join("proc").join(child_pid.to_string());
    fs::create_dir_all(&child_proc).unwrap();
    fs::write(
        child_proc.join("stat"),
        format!("{child_pid} (ffmpeg) S 1 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0"),
    )
    .unwrap();
    let deferred = mgr.restart_app_if_idle(TranscodeAppId::Silo).await.unwrap();
    assert!(!deferred.changed);
    assert!(deferred.detail.contains("active ffmpeg"));

    // Once idle, restart_app_if_idle restarts af-silo.service to pick up af-transcode group.
    fs::write(cg_dir.join("cgroup.procs"), format!("{FIXTURE_SILO_PID}\n")).unwrap();
    let silo_pid_ok = || {
        Ok(CommandOutput {
            exit_code: 0,
            stdout: format!("{FIXTURE_SILO_PID}\n"),
            stderr: String::new(),
        })
    };
    let silo_proc_restart = silo_proc.clone();
    fx.runner.clear_calls();
    fx.runner.push_rule(move |_, _| silo_pid_ok()); // app_main_pid
    fx.runner.push_rule(move |_, _| silo_pid_ok()); // app_running_ffmpeg
    fx.runner.push_rule(move |_, _| ok()); // setpriv
    fx.runner.push_rule(move |_, _| ok()); // daemon-reload
    fx.runner.push_rule(move |_, _| {
        fs::write(
            silo_proc_restart.join("status"),
            format!("Name:\tsilo\nGid:\t115\t115\t115\t115\nGroups:\t{FIXTURE_TRANSCODE_GID} \n"),
        )
        .unwrap();
        ok()
    }); // restart af-silo.service
    fx.runner.push_rule(move |_, _| silo_pid_ok()); // verify_app_uses_shim

    let silo_restarted = mgr.restart_app_if_idle(TranscodeAppId::Silo).await.unwrap();
    assert!(silo_restarted.changed);
    assert!(
        !mgr.inspect_app_paths(TranscodeAppId::Silo)
            .await
            .unwrap()
            .restart_required
    );
    assert!(
        !mgr.restart_app_if_idle(TranscodeAppId::Silo)
            .await
            .unwrap()
            .changed
    );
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
async fn worker_paths_dropin_sets_allowed_cwd_roots_for_default_and_custom_mounts() {
    let fx = TranscodeFixture::new();
    let silo_etc = fx.create_dir("/etc/silo");
    fs::write(
        silo_etc.join("silo.env"),
        "SILO_TRANSCODE_DIR=/srv/silo-custom-tc\n",
    )
    .unwrap();
    fx.create_dir("/srv/media/movies");
    let mgr = fx.manager();

    mgr.mount_transcode_dirs(
        "ctrl-1",
        "10.231.0.1",
        &[
            "/srv/silo-custom-tc".to_string(),
            "/var/cache/jellyfin/transcodes".to_string(),
        ],
    )
    .await
    .unwrap();

    let dropin_path = fx.root.join(
        "etc/systemd/system/af-transcode-worker.service.d/30-aetherflow-transcode-paths.conf",
    );
    let dropin_text = fs::read_to_string(&dropin_path).unwrap();
    assert!(dropin_text
        .contains("ReadWritePaths=-/srv/silo-custom-tc -/var/cache/jellyfin/transcodes\n"));
    assert!(dropin_text.contains(
        "Environment=AF_TRANSCODE_ALLOWED_CWD_ROOTS=/srv/silo-custom-tc:/var/cache/jellyfin:/var/cache/jellyfin/transcodes:/var/cache/silo\n"
    ));

    // Writable BindMedia adds to ReadWritePaths= but does NOT pollute AF_TRANSCODE_ALLOWED_CWD_ROOTS.
    let _env_guard = ENV_TEST_MUTEX.lock().await;
    mgr.bind_media_with_link(
        "/srv/media/movies",
        "/mnt/af-peers/ctrl-1/movies",
        true,
        Some("ctrl-1"),
    )
    .await
    .unwrap();
    let dropin_with_bind = fs::read_to_string(&dropin_path).unwrap();
    assert!(dropin_with_bind.contains(
        "ReadWritePaths=-/mnt/af-peers/ctrl-1/movies -/srv/silo-custom-tc -/var/cache/jellyfin/transcodes\n"
    ));
    assert!(dropin_with_bind.contains(
        "Environment=AF_TRANSCODE_ALLOWED_CWD_ROOTS=/srv/silo-custom-tc:/var/cache/jellyfin:/var/cache/jellyfin/transcodes:/var/cache/silo\n"
    ));

    // Space-containing path is quoted in systemd Environment= line.
    let mut rw = BTreeSet::new();
    let mut tc = BTreeSet::new();
    rw.insert("/srv/silo custom/tc".to_string());
    tc.insert("/srv/silo custom/tc".to_string());
    let quoted = render_worker_transcode_paths_dropin(&rw, &tc);
    assert!(quoted.contains(
        "Environment=\"AF_TRANSCODE_ALLOWED_CWD_ROOTS=/srv/silo custom/tc:/var/cache/jellyfin:/var/cache/silo\"\n"
    ));
}

#[tokio::test]
async fn inspect_all_apps_queries_worker_once_and_skips_uninstalled_and_unshimmed_probes() {
    // 1. Dedicated worker host: worker installed & active, neither Jellyfin nor Silo installed.
    let fx = TranscodeFixture::new();
    let mut worker_only_cfg = fx.config();
    worker_only_cfg.jellyfin_identity_override = None;
    worker_only_cfg.silo_identity_override = None;
    worker_only_cfg.transcode_worker_user_override = Some((995, 995));
    let worker_mgr = PeerTranscodeManager::new(worker_only_cfg, fx.runner.clone()).unwrap();
    worker_mgr.install_worker_unit().await.unwrap();
    fx.runner.set_worker_active(true);

    fx.runner.clear_calls();
    let worker_all = worker_mgr.inspect_all_apps().await.unwrap();
    assert_eq!(worker_all.apps.len(), 2);
    assert!(worker_all
        .apps
        .iter()
        .all(|a| !a.installed && a.worker_unit_installed && a.worker_unit_active));
    let calls = fx.runner.calls();
    let worker_checks = calls
        .iter()
        .filter(|c| {
            c.program == "systemctl"
                && c.args
                    == vec![
                        "is-active".to_string(),
                        PEER_TRANSCODE_WORKER_UNIT.to_string(),
                    ]
        })
        .count();
    assert_eq!(
        worker_checks, 1,
        "worker unit state must be queried once per inspect_all_apps call, got {calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c
            .args
            .iter()
            .any(|a| a == JELLYFIN_SERVICE_UNIT || a == SILO_SERVICE_UNIT)),
        "uninstalled apps must not trigger systemctl/proc probes, got {calls:?}"
    );

    // 2. Installed Jellyfin + Silo with worker installed, no shim and no drop-in enabled:
    //    worker queried once, zero MainPID /proc probes for either disabled unshimmed app.
    let mut both_cfg = fx.config();
    both_cfg.silo_identity_override = Some((FIXTURE_SILO_UID, FIXTURE_SILO_GID));
    let both_mgr = PeerTranscodeManager::new(both_cfg, fx.runner.clone()).unwrap();
    fx.runner.clear_calls();
    let both_all = both_mgr.inspect_all_apps().await.unwrap();
    assert!(both_all.apps[0].installed);
    assert!(both_all.apps[1].installed);
    let both_calls = fx.runner.calls();
    let both_worker_checks = both_calls
        .iter()
        .filter(|c| {
            c.program == "systemctl"
                && c.args
                    == vec![
                        "is-active".to_string(),
                        PEER_TRANSCODE_WORKER_UNIT.to_string(),
                    ]
        })
        .count();
    assert_eq!(both_worker_checks, 1);
    assert!(
        !both_calls
            .iter()
            .any(|c| c.program == "systemctl" && c.args.first().map(String::as_str) == Some("show")),
        "unshimmed disabled apps must not fork systemctl show MainPID, got {both_calls:?}"
    );
}

#[test]
fn af_release_reconcile_and_af_runner_renderers_share_byte_identical_contract() {
    struct TempRoot(PathBuf);
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let root_guard =
        TempRoot(env::temp_dir().join(format!("af-transcode-contract-{}", uuid::Uuid::new_v4())));
    let root = &root_guard.0;
    fs::create_dir_all(root).unwrap();
    fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();

    // (a) Isolated ReleaseConfig with an active release containing bin/af-transcode and current symlink.
    let release_cfg = af_release::ReleaseConfig::for_root(root);
    let active_release = release_cfg.releases_dir.join("1796099999");
    fs::create_dir_all(active_release.join("bin")).unwrap();
    fs::write(active_release.join("bin/af-transcode"), b"af-transcode-bin").unwrap();
    fs::set_permissions(
        active_release.join("bin/af-transcode"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    symlink(&active_release, &release_cfg.current_link).unwrap();

    // (b) Write live-host issue #30 state using af-runner's own renderers where they exist.
    fs::create_dir_all(&release_cfg.systemd_units_dst).unwrap();
    let worker_unit_path = release_cfg
        .systemd_units_dst
        .join(PEER_TRANSCODE_WORKER_UNIT);
    let stale_worker_unit = render_worker_service_unit(
        Path::new("/opt/AetherFlow/releases/1796015089/bin/af-transcode"),
        "/etc/aetherflow/transcode.env",
        "jellyfin",
        true,
    )
    .unwrap();
    fs::write(&worker_unit_path, stale_worker_unit).unwrap();

    let jf_dir = release_cfg
        .systemd_units_dst
        .join(format!("{JELLYFIN_SERVICE_UNIT}.d"));
    fs::create_dir_all(&jf_dir).unwrap();
    let jf_conf_path = jf_dir.join(APP_TRANSCODE_DROPIN_NAME);
    let jf_env_path = jf_dir.join(APP_FFMPEG_ENV_NAME);
    fs::write(
        &jf_conf_path,
        format!(
            "{PEER_MANAGED_HEADER}\n\
             [Service]\n\
             EnvironmentFile=-/etc/aetherflow/transcode.env\n\
             Environment=JELLYFIN_FFMPEG={DEFAULT_TRANSCODE_SHIM_PATH}\n\
             Environment=TMPDIR={DEFAULT_JELLYFIN_TMP_DIR}\n"
        ),
    )
    .unwrap();
    assert!(!jf_env_path.exists());

    let silo_dir = release_cfg
        .systemd_units_dst
        .join(format!("{SILO_SERVICE_UNIT}.d"));
    fs::create_dir_all(&silo_dir).unwrap();
    let silo_conf_path = silo_dir.join(APP_TRANSCODE_DROPIN_NAME);
    let silo_env_path = silo_dir.join(APP_FFMPEG_ENV_NAME);
    fs::write(
        &silo_conf_path,
        format!(
            "{PEER_MANAGED_HEADER}\n\
             [Service]\n\
             EnvironmentFile=-/etc/aetherflow/transcode.env\n"
        ),
    )
    .unwrap();
    assert!(!silo_env_path.exists());

    let api_conf_path = release_cfg
        .systemd_units_dst
        .join(format!("{API_SERVICE_UNIT}.d"))
        .join(API_TRANSCODE_DROPIN_NAME);
    fs::create_dir_all(api_conf_path.parent().unwrap()).unwrap();
    fs::write(
        &api_conf_path,
        format!(
            "{PEER_MANAGED_HEADER}\n\
             [Service]\n\
             EnvironmentFile=-/etc/aetherflow/transcode.env\n\
             SupplementaryGroups=jellyfin\n"
        ),
    )
    .unwrap();

    let runner_conf_path = release_cfg
        .systemd_units_dst
        .join(format!("{RUNNER_SERVICE_UNIT}.d"))
        .join(RUNNER_TRANSCODE_DROPIN_NAME);
    fs::create_dir_all(runner_conf_path.parent().unwrap()).unwrap();
    fs::write(
        &runner_conf_path,
        render_runner_transcode_dropin("/etc/aetherflow/transcode.env"),
    )
    .unwrap();

    let tmpfiles_dir = root.join("etc/tmpfiles.d");
    fs::create_dir_all(&tmpfiles_dir).unwrap();
    let dispatcher_tmpfiles_path = tmpfiles_dir.join(TRANSCODE_TMPFILES_CONF_NAME);
    fs::write(
        &dispatcher_tmpfiles_path,
        format!(
            "{PEER_MANAGED_HEADER}\n\
             d {DEFAULT_DISPATCHER_RUNTIME_DIR} 0750 aetherflow jellyfin -\n"
        ),
    )
    .unwrap();
    let silo_tmpfiles_path = tmpfiles_dir.join(SILO_TRANSCODE_TMPFILES_CONF_NAME);

    let shim_path = af_release::resolve_transcode_shim_path(&release_cfg);
    fs::create_dir_all(shim_path.parent().unwrap()).unwrap();
    fs::write(&shim_path, b"installed-shim").unwrap();
    fs::set_permissions(&shim_path, fs::Permissions::from_mode(0o755)).unwrap();

    // (c) Reconcile must recognise and rewrite every runner-written file.
    let report = af_release::reconcile_peer_transcode_state(&release_cfg).unwrap();
    assert!(report.worker_unit_changed);
    assert!(report.jellyfin_dropin_present);
    assert!(report.jellyfin_dropin_changed);
    assert!(report.api_dropin_changed);
    assert!(report.runner_dropin_changed);
    assert!(report.tmpfiles_changed);
    assert!(report.changed_apps.contains(&TranscodeAppId::Jellyfin));
    assert!(report.changed_apps.contains(&TranscodeAppId::Silo));

    let worker_text = fs::read_to_string(&worker_unit_path).unwrap();
    let jf_conf_text = fs::read_to_string(&jf_conf_path).unwrap();
    let jf_env_text = fs::read_to_string(&jf_env_path).unwrap();
    let silo_conf_text = fs::read_to_string(&silo_conf_path).unwrap();
    let silo_env_text = fs::read_to_string(&silo_env_path).unwrap();
    let api_conf_text = fs::read_to_string(&api_conf_path).unwrap();
    let runner_conf_text = fs::read_to_string(&runner_conf_path).unwrap();
    let dispatcher_tf_text = fs::read_to_string(&dispatcher_tmpfiles_path).unwrap();
    let silo_tf_text = fs::read_to_string(&silo_tmpfiles_path).unwrap();
    let transcode_env_text =
        fs::read_to_string(root.join("etc/aetherflow-transcode/transcode.env")).unwrap();

    assert!(worker_text.contains("ExecStart=/opt/AetherFlow/current/bin/af-transcode worker\n"));
    assert!(
        jf_env_text.contains("JELLYFIN_FFMPEG_OPT=--ffmpeg=/usr/lib/aetherflow/transcode/ffmpeg\n")
    );
    assert!(api_conf_text.contains("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n"));
    assert!(api_conf_text.contains("SupplementaryGroups=af-transcode\n"));
    assert!(!api_conf_text.contains("SupplementaryGroups=jellyfin"));

    let managed_outputs = [
        ("worker_unit", &worker_text),
        ("jellyfin_dropin", &jf_conf_text),
        ("jellyfin_env", &jf_env_text),
        ("silo_dropin", &silo_conf_text),
        ("silo_env", &silo_env_text),
        ("api_dropin", &api_conf_text),
        ("runner_dropin", &runner_conf_text),
        ("dispatcher_tmpfiles", &dispatcher_tf_text),
        ("silo_tmpfiles", &silo_tf_text),
    ];
    for (label, text) in managed_outputs {
        assert!(
            text.starts_with(PEER_MANAGED_HEADER),
            "{label} must start with canonical PEER_MANAGED_HEADER, got:\n{text}"
        );
    }

    // (d) Second reconcile pass is completely idempotent.
    let report2 = af_release::reconcile_peer_transcode_state(&release_cfg).unwrap();
    assert!(!report2.any_changes());

    // (e) Byte-for-byte parity between af-release's output and af-runner's own renderers.
    assert_eq!(
        worker_text,
        render_worker_service_unit(
            Path::new("/opt/AetherFlow/current/bin/af-transcode"),
            DEFAULT_TRANSCODE_ENV_FILE,
            "jellyfin",
            true,
        )
        .unwrap(),
        "worker unit renderer drift between af-release and af-runner"
    );
    assert_eq!(
        jf_conf_text,
        render_jellyfin_transcode_dropin(
            DEFAULT_TRANSCODE_ENV_FILE,
            "/etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.env",
        ),
        "Jellyfin drop-in renderer drift between af-release and af-runner"
    );
    assert_eq!(
        jf_env_text,
        render_jellyfin_ffmpeg_env_file(DEFAULT_TRANSCODE_SHIM_PATH),
        "Jellyfin env renderer drift between af-release and af-runner"
    );
    assert_eq!(
        silo_conf_text,
        render_silo_transcode_dropin(
            DEFAULT_TRANSCODE_ENV_FILE,
            "/etc/systemd/system/af-silo.service.d/20-aetherflow-transcode.env",
            DEFAULT_SILO_TMP_DIR,
        ),
        "Silo drop-in renderer drift between af-release and af-runner"
    );
    assert_eq!(
        silo_env_text,
        render_silo_ffmpeg_env_file(DEFAULT_TRANSCODE_SHIM_PATH, DEFAULT_SILO_TMP_DIR),
        "Silo env renderer drift between af-release and af-runner"
    );
    assert_eq!(
        api_conf_text,
        render_api_transcode_dropin(DEFAULT_TRANSCODE_ENV_FILE),
        "API drop-in renderer drift between af-release and af-runner"
    );
    assert_eq!(
        runner_conf_text,
        render_runner_transcode_dropin(DEFAULT_TRANSCODE_ENV_FILE),
        "runner drop-in renderer drift between af-release and af-runner"
    );
    assert_eq!(
        dispatcher_tf_text,
        render_tmpfiles_conf(),
        "dispatcher tmpfiles renderer drift between af-release and af-runner"
    );
    assert_eq!(
        silo_tf_text,
        render_silo_tmpfiles_conf(DEFAULT_SILO_TMP_DIR),
        "Silo tmpfiles renderer drift between af-release and af-runner"
    );
    assert_eq!(
        transcode_env_text,
        render_default_transcode_env_file(),
        "default transcode.env renderer drift between af-release and af-runner"
    );

    // (f) af-runner's managed-file checks accept every af-release-written file.
    for (label, text) in managed_outputs {
        assert!(
            managed_header_matches(text.as_bytes()),
            "af-runner managed_header_matches rejected af-release output for {label}"
        );
    }
    let mgr = PeerTranscodeManager::new(
        PeerTranscodePathsConfig::isolated(root),
        MockCommandRunner::new(),
    )
    .unwrap();
    let systemd_dir = ReceiptDirectory::open_existing(&release_cfg.systemd_units_dst)
        .unwrap()
        .expect("systemd units dir exists");
    let read_back = mgr
        .read_managed_file_checked(&systemd_dir, PEER_TRANSCODE_WORKER_UNIT, true)
        .unwrap()
        .expect("worker unit readable by af-runner");
    assert_eq!(read_back, worker_text.as_bytes());
    mgr.write_managed_file_atomic(
        &systemd_dir,
        PEER_TRANSCODE_WORKER_UNIT,
        worker_text.as_bytes(),
        0o644,
    )
    .unwrap();
}

#[test]
fn transcode_managed_checks_accept_legacy_header_and_overwrite_atomically() {
    use af_models::peer_managed::LEGACY_PEER_TRANSCODE_MANAGED_HEADER;

    let legacy_unit = format!(
        "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n\
         {TRANSCODE_MOUNT_PURPOSE_HEADER}\n\
         [Mount]\n\
         Where=/var/cache/jellyfin/transcodes\n\
         Options=rw\n"
    );
    assert!(managed_header_matches(legacy_unit.as_bytes()));
    assert!(has_managed_purpose(
        legacy_unit.as_bytes(),
        TRANSCODE_MOUNT_PURPOSE_HEADER
    ));
    let parsed = extract_managed_worker_mount_path(legacy_unit.as_bytes())
        .expect("legacy-header transcode mount should be parsed");
    assert_eq!(parsed.where_path, "/var/cache/jellyfin/transcodes");
    assert!(parsed.is_transcode_mount);

    let legacy_bind = format!(
        "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n\
         {TRANSCODE_BIND_PURPOSE_HEADER}\n\
         [Mount]\n\
         Where=/srv/media/movies\n\
         Options=bind,ro\n"
    );
    assert!(is_managed_bind_unit_for_path(
        legacy_bind.as_bytes(),
        "/srv/media/movies"
    ));

    let fx = TranscodeFixture::new();
    let mgr = fx.manager();
    let dir_path = fx.create_dir("/etc/systemd/system/jellyfin.service.d");
    let dropin_path = dir_path.join(APP_TRANSCODE_DROPIN_NAME);
    fs::write(
        &dropin_path,
        format!("{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n[Service]\nEnvironment=OLD=1\n"),
    )
    .unwrap();

    let dir = ReceiptDirectory::open_existing(&dir_path)
        .unwrap()
        .expect("drop-in dir exists");
    let read_legacy = mgr
        .read_managed_file_checked(&dir, APP_TRANSCODE_DROPIN_NAME, true)
        .unwrap()
        .expect("legacy-header drop-in must be recognised as managed");
    assert!(read_legacy.starts_with(LEGACY_PEER_TRANSCODE_MANAGED_HEADER.as_bytes()));

    let canonical_replacement = format!("{PEER_MANAGED_HEADER}\n[Service]\nEnvironment=NEW=1\n");
    mgr.write_managed_file_atomic(
        &dir,
        APP_TRANSCODE_DROPIN_NAME,
        canonical_replacement.as_bytes(),
        0o644,
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(&dropin_path).unwrap(),
        canonical_replacement
    );

    // Unmanaged file without any managed header is still rejected.
    fs::write(&dropin_path, "[Service]\nEnvironment=OPERATOR=1\n").unwrap();
    let err = mgr
        .write_managed_file_atomic(
            &dir,
            APP_TRANSCODE_DROPIN_NAME,
            canonical_replacement.as_bytes(),
            0o644,
        )
        .unwrap_err();
    assert!(matches!(err, PeerTranscodeError::UnmanagedFile(_)));
}

#[tokio::test]
async fn ensure_dispatcher_dir_migrates_legacy_jellyfin_dropin_and_writes_companion_env() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    let jf_dir = fx.create_dir("/etc/systemd/system/jellyfin.service.d");
    let jf_conf = jf_dir.join(JELLYFIN_TRANSCODE_DROPIN_NAME);
    let jf_env = jf_dir.join(JELLYFIN_FFMPEG_ENV_NAME);
    let legacy_conf = format!(
        "{PEER_MANAGED_HEADER}\n\
         [Service]\n\
         EnvironmentFile=-/etc/aetherflow/transcode.env\n\
         Environment=JELLYFIN_FFMPEG={DEFAULT_TRANSCODE_SHIM_PATH}\n\
         Environment=TMPDIR={DEFAULT_JELLYFIN_TMP_DIR}\n"
    );
    fs::write(&jf_conf, &legacy_conf).unwrap();
    assert!(!jf_env.exists());

    let report = mgr.ensure_dispatcher_dir().await.unwrap();
    assert!(report.changed);
    assert!(report.units.contains(&JELLYFIN_SERVICE_UNIT.to_string()));

    let expected_conf = render_jellyfin_transcode_dropin(
        DEFAULT_TRANSCODE_ENV_FILE,
        "/etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.env",
    );
    let expected_env = render_jellyfin_ffmpeg_env_file(DEFAULT_TRANSCODE_SHIM_PATH);
    assert_eq!(fs::read_to_string(&jf_conf).unwrap(), expected_conf);
    assert_eq!(fs::read_to_string(&jf_env).unwrap(), expected_env);
    assert_eq!(
        fs::metadata(&jf_conf).unwrap().permissions().mode() & 0o777,
        0o644
    );
    assert_eq!(
        fs::metadata(&jf_env).unwrap().permissions().mode() & 0o777,
        0o644
    );

    // Subsequent call is idempotent and does not invoke systemctl.
    fx.runner.clear_calls();
    let second = mgr.ensure_dispatcher_dir().await.unwrap();
    assert!(!second.changed);
    assert!(fx.runner.calls().is_empty());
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

#[tokio::test]
async fn ensure_dispatcher_dir_repairs_missing_and_stale_jellyfin_env_when_conf_already_migrated() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    // Provision dispatcher baseline so only the Jellyfin companion `.env` needs repair.
    mgr.ensure_dispatcher_dir().await.unwrap();

    let jf_dir = fx.create_dir("/etc/systemd/system/jellyfin.service.d");
    let jf_conf = jf_dir.join(JELLYFIN_TRANSCODE_DROPIN_NAME);
    let jf_env = jf_dir.join(JELLYFIN_FFMPEG_ENV_NAME);
    let migrated_conf = render_jellyfin_transcode_dropin(
        DEFAULT_TRANSCODE_ENV_FILE,
        "/etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.env",
    );
    fs::write(&jf_conf, &migrated_conf).unwrap();
    assert!(!jf_env.exists());

    // 1. Missing `.env` with already-migrated `.conf` (has SupplementaryGroups=af-transcode): repaired.
    fx.runner.clear_calls();
    let repaired_missing = mgr.ensure_dispatcher_dir().await.unwrap();
    assert!(repaired_missing.changed);
    assert!(!repaired_missing.api_restart_required);
    assert!(repaired_missing
        .units
        .contains(&JELLYFIN_SERVICE_UNIT.to_string()));
    assert!(fx
        .runner
        .calls()
        .iter()
        .any(|c| c.program == "systemctl" && c.args == vec!["daemon-reload".to_string()]));
    let expected_env = render_jellyfin_ffmpeg_env_file(DEFAULT_TRANSCODE_SHIM_PATH);
    assert_eq!(fs::read_to_string(&jf_env).unwrap(), expected_env);
    assert_eq!(
        fs::metadata(&jf_env).unwrap().permissions().mode() & 0o777,
        0o644
    );

    // 2. Managed-but-stale `.env` with already-migrated `.conf`: overwritten with canonical content.
    let stale_env = format!(
        "{PEER_MANAGED_HEADER}\n\
         JELLYFIN_FFMPEG_OPT=--ffmpeg=/usr/lib/jellyfin-ffmpeg/ffmpeg\n"
    );
    fs::write(&jf_env, &stale_env).unwrap();

    fx.runner.clear_calls();
    let repaired_stale = mgr.ensure_dispatcher_dir().await.unwrap();
    assert!(repaired_stale.changed);
    assert!(repaired_stale
        .units
        .contains(&JELLYFIN_SERVICE_UNIT.to_string()));
    assert!(fx
        .runner
        .calls()
        .iter()
        .any(|c| c.program == "systemctl" && c.args == vec!["daemon-reload".to_string()]));
    assert_eq!(fs::read_to_string(&jf_env).unwrap(), expected_env);
    assert_eq!(
        fs::metadata(&jf_env).unwrap().permissions().mode() & 0o777,
        0o644
    );

    // 3. Subsequent call is idempotent.
    fx.runner.clear_calls();
    let steady = mgr.ensure_dispatcher_dir().await.unwrap();
    assert!(!steady.changed);
    assert!(fx.runner.calls().is_empty());
}

#[tokio::test]
async fn ensure_dispatcher_dir_rolls_back_jellyfin_env_on_daemon_reload_failure() {
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();

    // 1. Newly written `.env` is removed and legacy `.conf` is restored on daemon-reload failure.
    let jf_dir = fx.create_dir("/etc/systemd/system/jellyfin.service.d");
    let jf_conf = jf_dir.join(JELLYFIN_TRANSCODE_DROPIN_NAME);
    let jf_env = jf_dir.join(JELLYFIN_FFMPEG_ENV_NAME);
    let legacy_conf = format!(
        "{PEER_MANAGED_HEADER}\n\
         [Service]\n\
         EnvironmentFile=-/etc/aetherflow/transcode.env\n\
         Environment=JELLYFIN_FFMPEG={DEFAULT_TRANSCODE_SHIM_PATH}\n\
         Environment=TMPDIR={DEFAULT_JELLYFIN_TMP_DIR}\n"
    );
    fs::write(&jf_conf, &legacy_conf).unwrap();
    assert!(!jf_env.exists());

    fx.runner.push_rule(|program, args| {
        assert_eq!(program, "systemctl");
        assert_eq!(args, &["daemon-reload".to_string()]);
        Ok(CommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "simulated daemon-reload failure".to_string(),
        })
    });
    let err = mgr.ensure_dispatcher_dir().await.unwrap_err();
    assert!(
        matches!(err, PeerTranscodeError::Runtime(_)),
        "expected Runtime error on daemon-reload failure, got {err:?}"
    );
    assert!(
        !jf_env.exists(),
        "newly written companion .env must be removed on daemon-reload rollback"
    );
    assert_eq!(
        fs::read_to_string(&jf_conf).unwrap(),
        legacy_conf,
        "legacy Jellyfin drop-in must be restored on daemon-reload rollback"
    );

    // 2. Previously existing managed `.env` is restored byte-for-byte on daemon-reload failure.
    let migrated_conf = render_jellyfin_transcode_dropin(
        DEFAULT_TRANSCODE_ENV_FILE,
        "/etc/systemd/system/jellyfin.service.d/20-aetherflow-transcode.env",
    );
    let prev_managed_env = format!(
        "{PEER_MANAGED_HEADER}\n\
         JELLYFIN_FFMPEG_OPT=--ffmpeg=/opt/old-shim/ffmpeg\n"
    );
    fs::write(&jf_conf, &migrated_conf).unwrap();
    fs::write(&jf_env, &prev_managed_env).unwrap();

    fx.runner.push_rule(|program, args| {
        assert_eq!(program, "systemctl");
        assert_eq!(args, &["daemon-reload".to_string()]);
        Ok(CommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "simulated daemon-reload failure 2".to_string(),
        })
    });
    let err = mgr.ensure_dispatcher_dir().await.unwrap_err();
    assert!(
        matches!(err, PeerTranscodeError::Runtime(_)),
        "expected Runtime error on second daemon-reload failure, got {err:?}"
    );
    assert_eq!(
        fs::read_to_string(&jf_env).unwrap(),
        prev_managed_env,
        "previously existing managed .env must be restored on daemon-reload rollback"
    );
    assert_eq!(
        fs::metadata(&jf_env).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[tokio::test]
async fn install_worker_unit_refreshes_existing_managed_tmpfiles_without_creating_on_worker_only() {
    // 1. Worker-only host with no `/etc/tmpfiles.d`: install_worker_unit does NOT create
    //    `/etc/tmpfiles.d`, `aetherflow-transcode.conf`, or `/run/aetherflow-transcode`.
    let fx_worker_only = TranscodeFixture::new();
    let mgr_worker_only = fx_worker_only.manager();
    let worker_only_report = mgr_worker_only.install_worker_unit().await.unwrap();
    assert!(worker_only_report.changed);
    assert!(!fx_worker_only.root.join("etc/tmpfiles.d").exists());
    assert!(!fx_worker_only
        .root
        .join("etc/tmpfiles.d/aetherflow-transcode.conf")
        .exists());
    assert!(!fx_worker_only
        .root
        .join("run/aetherflow-transcode")
        .exists());

    // 2. Worker-only host where `/etc/tmpfiles.d` already exists without `aetherflow-transcode.conf`:
    //    install_worker_unit STILL must not create `aetherflow-transcode.conf`.
    let tmpfiles_dir_wo = fx_worker_only.create_dir("/etc/tmpfiles.d");
    let worker_only_second = mgr_worker_only.install_worker_unit().await.unwrap();
    assert!(!worker_only_second.changed);
    assert!(!tmpfiles_dir_wo.join(TRANSCODE_TMPFILES_CONF_NAME).exists());

    // 3. Controller+worker host with legacy managed `/etc/tmpfiles.d/aetherflow-transcode.conf`
    //    (`aetherflow jellyfin`): install_worker_unit refreshes it to `aetherflow af-transcode`.
    let fx = TranscodeFixture::new();
    let mgr = fx.manager();
    let tmpfiles_dir = fx.create_dir("/etc/tmpfiles.d");
    let tmpfiles_path = tmpfiles_dir.join(TRANSCODE_TMPFILES_CONF_NAME);
    let legacy_tmpfiles = format!(
        "{PEER_MANAGED_HEADER}\nd {DEFAULT_DISPATCHER_RUNTIME_DIR} 0750 aetherflow jellyfin -\n"
    );
    fs::write(&tmpfiles_path, &legacy_tmpfiles).unwrap();

    let report = mgr.install_worker_unit().await.unwrap();
    assert!(report.changed);
    let expected_tmpfiles = render_tmpfiles_conf();
    assert_eq!(
        fs::read_to_string(&tmpfiles_path).unwrap(),
        expected_tmpfiles
    );
    assert!(
        expected_tmpfiles.contains("d /run/aetherflow-transcode 0750 aetherflow af-transcode -")
    );
    assert_eq!(
        fs::metadata(&tmpfiles_path).unwrap().permissions().mode() & 0o777,
        0o644
    );

    // Idempotent second call reports no changes.
    let second = mgr.install_worker_unit().await.unwrap();
    assert!(!second.changed);

    // 4. Rollback on `systemctl enable --now` failure restores previous managed tmpfiles.d rule.
    fs::write(&tmpfiles_path, &legacy_tmpfiles).unwrap();
    fx.runner.push_rule(|program, args| {
        assert_eq!(program, "systemctl");
        assert_eq!(args, &["daemon-reload".to_string()]);
        Ok(CommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    });
    fx.runner.push_rule(|program, args| {
        assert_eq!(program, "systemctl");
        assert_eq!(
            args,
            &[
                "enable".to_string(),
                "--now".to_string(),
                PEER_TRANSCODE_WORKER_UNIT.to_string(),
            ]
        );
        Ok(CommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "simulated enable failure".to_string(),
        })
    });
    let err = mgr.install_worker_unit().await.unwrap_err();
    assert!(
        matches!(err, PeerTranscodeError::Runtime(_)),
        "expected Runtime error on enable failure, got {err:?}"
    );
    assert_eq!(
        fs::read_to_string(&tmpfiles_path).unwrap(),
        legacy_tmpfiles,
        "legacy tmpfiles rule must be restored on install_worker_unit rollback"
    );

    // 5. Unmanaged `/etc/tmpfiles.d/aetherflow-transcode.conf` is refused and preserved untouched.
    let fx_unmanaged = TranscodeFixture::new();
    let mgr_unmanaged = fx_unmanaged.manager();
    let unmanaged_dir = fx_unmanaged.create_dir("/etc/tmpfiles.d");
    let unmanaged_path = unmanaged_dir.join(TRANSCODE_TMPFILES_CONF_NAME);
    let unmanaged_content = "d /run/aetherflow-transcode 0755 root root -\n";
    fs::write(&unmanaged_path, unmanaged_content).unwrap();

    let err = mgr_unmanaged.install_worker_unit().await.unwrap_err();
    assert!(
        err.is_unmanaged_file(),
        "expected UnmanagedFile for unmanaged tmpfiles.d conf, got {err:?}"
    );
    assert_eq!(
        fs::read_to_string(&unmanaged_path).unwrap(),
        unmanaged_content
    );
    assert!(!fx_unmanaged
        .root
        .join("etc/systemd/system/af-transcode-worker.service")
        .exists());

    // 6. Symlinked `/etc/tmpfiles.d/aetherflow-transcode.conf` is refused with Conflict.
    let decoy = fx_unmanaged.root.join("decoy-tmpfiles.conf");
    fs::write(&decoy, &legacy_tmpfiles).unwrap();
    fs::remove_file(&unmanaged_path).unwrap();
    symlink(&decoy, &unmanaged_path).unwrap();

    let err = mgr_unmanaged.install_worker_unit().await.unwrap_err();
    assert!(
        matches!(err, PeerTranscodeError::Conflict(_)),
        "expected Conflict for symlinked tmpfiles.d conf, got {err:?}"
    );
}
