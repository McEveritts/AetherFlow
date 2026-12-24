//! Shared helper for spawning isolated child test processes in `af-api`.
//!
//! Captures process-start `cwd` and `TMPDIR` once so child test processes never inherit
//! ephemeral directories from concurrent libtest threads, and enforces a bounded wait with
//! automatic kill on timeout so a stuck child can never hang `cargo test` indefinitely.
//!
//! Also pins the environment every test process starts from, so no test reads a live
//! AetherFlow install on the machine running the suite (see [`host_isolation_entries`]).

use once_cell::sync::Lazy;
use std::ffi::OsString;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) const DEFAULT_CHILD_TEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Environment every `af-api` test process starts with unless the caller already chose a value.
///
/// Without it a test that sets no overrides falls through to the live host: `/etc/aetherflow`
/// env files (database path, encryption key), the installed catalog under `/opt/AetherFlow`, and
/// the running privileged runner and transcode worker sockets.
fn host_isolation_entries() -> [(&'static str, String); 6] {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .and_then(std::path::Path::parent)
        .expect("resolve workspace root from CARGO_MANIFEST_DIR");
    let config_dir = repo_root
        .join("config")
        .canonicalize()
        .unwrap_or_else(|_| repo_root.join("config"));
    [
        ("AETHERFLOW_DISABLE_HOST_ENV_FILE", "1".to_string()),
        ("AETHERFLOW_SKIP_ENV_FILES", "1".to_string()),
        (
            "AETHERFLOW_PACKAGES_CONFIG",
            config_dir
                .join("packages.json")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
            config_dir
                .join("package_automation.json")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "AETHERFLOW_RUNNER_SOCK",
            "/nonexistent/aetherflow-test/runner.sock".to_string(),
        ),
        (
            "AF_TRANSCODE_WORKER_SOCK",
            "/nonexistent/aetherflow-test/worker.sock".to_string(),
        ),
    ]
}

/// Applies [`host_isolation_entries`] before `main`, while the process still has a single thread.
/// Setting it from a test would race with every other libtest thread that reads the environment.
#[cfg(target_os = "linux")]
extern "C" fn pin_host_isolation() {
    for (key, value) in host_isolation_entries() {
        if std::env::var_os(key).is_none() {
            std::env::set_var(key, value);
        }
    }
}

#[cfg(target_os = "linux")]
#[used]
#[link_section = ".init_array"]
static PIN_HOST_ISOLATION: extern "C" fn() = pin_host_isolation;

#[cfg(target_os = "linux")]
#[test]
fn every_test_process_starts_isolated_from_the_live_host() {
    let entries = host_isolation_entries();
    if std::env::var_os("AF_HOST_ISOLATION_CHILD").is_none() {
        let exe = std::env::current_exe().expect("resolve current test executable");
        let mut cmd = Command::new(exe);
        cmd.args([
            "--exact",
            "test_subprocess::every_test_process_starts_isolated_from_the_live_host",
        ])
        .env("AF_HOST_ISOLATION_CHILD", "1");
        for (key, _) in &entries {
            cmd.env_remove(key);
        }
        let output = output_command_with_timeout(
            &mut cmd,
            "host isolation baseline",
            DEFAULT_CHILD_TEST_TIMEOUT,
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed; 0 failed"),
            "host isolation baseline failed ({}):\n{stdout}",
            output.status
        );
        return;
    }
    for (key, value) in &entries {
        assert_eq!(std::env::var(key).as_deref(), Ok(value.as_str()), "{key}");
    }
}

/// Deletes `dir` when this test process exits, whether its tests passed or failed.
///
/// `/tmp` is often kept in memory, so leftovers from every test process add up. Only a process
/// that is killed leaves its folder behind.
pub(crate) fn remove_dir_at_exit(dir: PathBuf) {
    static DIRS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    extern "C" fn remove_dirs() {
        for dir in DIRS.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    let mut dirs = DIRS.lock().unwrap_or_else(|e| e.into_inner());
    if dirs.is_empty() {
        // SAFETY: `remove_dirs` is a plain function that does not unwind.
        unsafe { libc::atexit(remove_dirs) };
    }
    dirs.push(dir);
}

struct StableProcessEnv {
    cwd: Option<PathBuf>,
    tmpdir: Option<OsString>,
}

static STABLE_PROCESS_ENV: Lazy<StableProcessEnv> = Lazy::new(|| StableProcessEnv {
    cwd: std::env::current_dir().ok(),
    tmpdir: std::env::var_os("TMPDIR"),
});

/// Pins `TMPDIR` and working directory on `cmd` to the stable values observed at process start.
pub(crate) fn configure_std_command(cmd: &mut Command) {
    match &STABLE_PROCESS_ENV.tmpdir {
        Some(val) => {
            cmd.env("TMPDIR", val);
        }
        None => {
            cmd.env_remove("TMPDIR");
        }
    }
    if let Some(ref cwd) = STABLE_PROCESS_ENV.cwd {
        if cwd.is_dir() {
            cmd.current_dir(cwd);
        }
    }
}

/// Pins `TMPDIR` and working directory on a `tokio::process::Command` to the stable values
/// observed at process start.
pub(crate) fn configure_tokio_command(cmd: &mut tokio::process::Command) {
    match &STABLE_PROCESS_ENV.tmpdir {
        Some(val) => {
            cmd.env("TMPDIR", val);
        }
        None => {
            cmd.env_remove("TMPDIR");
        }
    }
    if let Some(ref cwd) = STABLE_PROCESS_ENV.cwd {
        if cwd.is_dir() {
            cmd.current_dir(cwd);
        }
    }
}

fn wait_child_with_timeout(
    child: &mut Child,
    label: &str,
    timeout: Duration,
) -> Result<ExitStatus, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let pid = child.id();
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "isolated child test `{label}` (pid {pid}) timed out after {}ms and was killed",
                        timeout.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "failed waiting for isolated child test `{label}`: {err}"
                ));
            }
        }
    }
}

/// Runs `cmd` with stable `TMPDIR`/`cwd` and a hard timeout, killing the child if it exceeds
/// `timeout`.
pub(crate) fn run_command_with_timeout(
    cmd: &mut Command,
    label: &str,
    timeout: Duration,
) -> ExitStatus {
    configure_std_command(cmd);
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|err| panic!("failed to spawn isolated child test `{label}`: {err}"));
    match wait_child_with_timeout(&mut child, label, timeout) {
        Ok(status) => status,
        Err(msg) => panic!("{msg}"),
    }
}

/// Runs `cmd` capturing stdout/stderr with stable `TMPDIR`/`cwd` and a hard timeout.
/// Drains both pipes concurrently so verbose children cannot block on OS pipe buffers.
pub(crate) fn output_command_with_timeout(
    cmd: &mut Command,
    label: &str,
    timeout: Duration,
) -> Output {
    configure_std_command(cmd);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|err| panic!("failed to spawn isolated child test `{label}`: {err}"));

    let mut stdout_pipe = child.stdout.take().expect("piped child stdout");
    let mut stderr_pipe = child.stderr.take().expect("piped child stderr");
    let stdout_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });

    let wait_result = wait_child_with_timeout(&mut child, label, timeout);
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();

    match wait_result {
        Ok(status) => Output {
            status,
            stdout,
            stderr,
        },
        Err(msg) => panic!(
            "{msg}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr),
        ),
    }
}

/// Re-executes the current test binary for `test_name` with `env_key=env_value`, stable
/// `TMPDIR`/`cwd`, and [`DEFAULT_CHILD_TEST_TIMEOUT`], asserting exit success.
pub(crate) fn run_exact_test(test_name: &str, env_key: &str, env_value: &str) {
    run_exact_test_with_timeout(test_name, env_key, env_value, DEFAULT_CHILD_TEST_TIMEOUT);
}

/// Re-executes the current test binary for `test_name` with an explicit timeout.
pub(crate) fn run_exact_test_with_timeout(
    test_name: &str,
    env_key: &str,
    env_value: &str,
    timeout: Duration,
) {
    let exe = std::env::current_exe().expect("resolve current test executable");
    let mut cmd = Command::new(exe);
    cmd.args(["--exact", test_name, "--nocapture"])
        .env(env_key, env_value);
    let status = run_command_with_timeout(&mut cmd, test_name, timeout);
    assert!(
        status.success(),
        "isolated child test `{test_name}` failed with status {status}"
    );
}
