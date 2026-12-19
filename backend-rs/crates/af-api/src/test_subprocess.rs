//! Shared helper for spawning isolated child test processes in `af-api`.
//!
//! Captures process-start `cwd` and `TMPDIR` once so child test processes never inherit
//! ephemeral directories from concurrent libtest threads, and enforces a bounded wait with
//! automatic kill on timeout so a stuck child can never hang `cargo test` indefinitely.

use once_cell::sync::Lazy;
use std::ffi::OsString;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

pub(crate) const DEFAULT_CHILD_TEST_TIMEOUT: Duration = Duration::from_secs(120);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn timeout_kills_hung_child_promptly() {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("30");
        let start = Instant::now();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = run_command_with_timeout(
                &mut cmd,
                "synthetic_hung_child",
                Duration::from_millis(150),
            );
        }));
        let elapsed = start.elapsed();
        assert!(outcome.is_err(), "hung child must panic on timeout");
        assert!(
            elapsed < Duration::from_secs(5),
            "timeout kill took unexpectedly long: {elapsed:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn configure_std_command_pins_stable_tmpdir_and_cwd() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "printf '%s\\n%s\\n' \"$TMPDIR\" \"$(pwd -P)\""]);
        let output =
            output_command_with_timeout(&mut cmd, "stable_env_probe", Duration::from_secs(5));
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout);
        let mut lines = text.lines();
        let observed_tmpdir = lines.next().unwrap_or_default();
        let observed_cwd = lines.next().unwrap_or_default();

        let expected_tmpdir = STABLE_PROCESS_ENV
            .tmpdir
            .as_deref()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        assert_eq!(observed_tmpdir, expected_tmpdir);
        if let Some(ref cwd) = STABLE_PROCESS_ENV.cwd {
            if let Ok(canon) = std::fs::canonicalize(cwd) {
                assert_eq!(PathBuf::from(observed_cwd), canon);
            }
        }
    }
}
