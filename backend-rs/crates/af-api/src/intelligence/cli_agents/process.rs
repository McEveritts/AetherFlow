//! Bounded subprocess plumbing shared by the CLI drivers.

use super::{sanitize_detail, timeout_error, CliError, CliErrorKind, CliRuntime};
use serde_json::Value;
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::Instant;

/// Longest single protocol line accepted from a CLI.
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Total protocol bytes accepted from one process. Streaming protocols wrap
/// every delta in an envelope, so this is well above the assistant text cap.
const MAX_STREAM_BYTES: usize = 16 * 1024 * 1024;
const STDERR_TAIL_BYTES: usize = 8 * 1024;

/// Environment variables as handed to a CLI.
pub(super) type EnvVars = Vec<(&'static str, OsString)>;

fn create_private_dir(path: &Path) -> Result<(), CliError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|error| {
            CliError::trusted(
                CliErrorKind::Failed,
                format!(
                    "Cannot create the AI CLI directory {}: {error}. Check AF_AI_CLI_HOME.",
                    path.display()
                ),
            )
        })
}

/// Create a directory below the CLI home with mode 0700.
pub(super) fn ensure_home_dir(rt: &CliRuntime, relative: &str) -> Result<PathBuf, CliError> {
    create_private_dir(&rt.home)?;
    let path = rt.home.join(relative);
    create_private_dir(&path)?;
    Ok(path)
}

/// Per-run scratch space, removed on drop. `cwd` stays empty; `tmp` is the
/// CLI's `TMPDIR`; files the driver has to pass by path live next to them.
pub(super) struct RunDir {
    root: PathBuf,
    cwd: PathBuf,
    tmp: PathBuf,
}

/// The directory below the CLI home that holds the per-run directories.
pub(super) const RUNS_DIR: &str = ".aetherflow-runs";

impl RunDir {
    pub(super) fn create(rt: &CliRuntime) -> Result<Self, CliError> {
        let runs = ensure_home_dir(rt, RUNS_DIR)?;
        // A CLI can write its home: do not follow a link it planted out of it.
        let inside = match (runs.canonicalize(), rt.home.canonicalize()) {
            (Ok(runs), Ok(home)) => runs.starts_with(home),
            _ => false,
        };
        if !inside {
            return Err(CliError::trusted(
                CliErrorKind::Failed,
                format!(
                    "Refusing to start: {} leads outside the AI CLI home. Remove that link.",
                    runs.display()
                ),
            ));
        }
        let root = runs.join(uuid::Uuid::new_v4().to_string());
        let cwd = root.join("cwd");
        create_private_dir(&cwd)?;
        let tmp = root.join("tmp");
        create_private_dir(&tmp)?;
        Ok(Self { root, cwd, tmp })
    }

    pub(super) fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Write a private file outside the working directory.
    pub(super) fn write_file(&self, name: &str, contents: &str) -> Result<PathBuf, CliError> {
        use std::io::Write as _;
        let path = self.root.join(name);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .and_then(|mut file| file.write_all(contents.as_bytes()))
            .map_err(|error| CliError::failed(format!("Cannot prepare the CLI run: {error}")))?;
        Ok(path)
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.root) {
            tracing::debug!(%error, "Could not remove an AI CLI run directory");
        }
    }
}

/// The complete environment of a CLI process. Nothing is inherited, so API keys
/// and tokens in the API's environment never reach the CLI and the
/// subscription sign-in is used.
pub(super) fn minimal_env(rt: &CliRuntime, binary: &Path, tmp: &Path, extra: &EnvVars) -> EnvVars {
    // Script launchers (`#!/usr/bin/env node`) usually sit next to their runtime.
    let path = binary
        .parent()
        .and_then(|dir| {
            std::env::join_paths(
                std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&rt.path)),
            )
            .ok()
        })
        .unwrap_or_else(|| rt.path.clone());
    let mut env: EnvVars = vec![
        ("PATH", path),
        ("HOME", rt.home.clone().into_os_string()),
        ("LANG", OsString::from(&rt.lang)),
        ("TERM", OsString::from("dumb")),
        // The sandbox denies the system temporary directories.
        ("TMPDIR", tmp.as_os_str().to_owned()),
    ];
    env.extend(
        extra
            .iter()
            .filter(|(key, _)| !key.ends_with("_API_KEY") && !key.ends_with("_TOKEN"))
            .cloned(),
    );
    env
}

/// A running, sandboxed CLI with piped stdio. Dropping it kills the whole process group.
pub(super) struct Session {
    child: Child,
    process_group: Option<i32>,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    line: Vec<u8>,
    received: usize,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    stderr_task: Option<tokio::task::JoinHandle<()>>,
    /// Protocol message asking the CLI to stop, sent before killing it.
    pub(super) cancel_message: Option<Value>,
}

impl Session {
    pub(super) async fn spawn<S: AsRef<OsStr>>(
        rt: &CliRuntime,
        binary: &Path,
        args: &[S],
        extra_env: &EnvVars,
        run_dir: &RunDir,
    ) -> Result<Self, CliError> {
        let env = minimal_env(rt, binary, &run_dir.tmp, extra_env);
        let search_path = env
            .iter()
            .find(|(key, _)| *key == "PATH")
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        let mut command = Command::new(binary);
        command
            .args(args)
            .env_clear()
            .envs(env)
            .current_dir(run_dir.cwd())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command.as_std_mut().process_group(0);
        rt.sandbox
            .apply(command.as_std_mut(), &rt.home, binary, &search_path)?;

        let mut attempts = 0;
        let mut child = loop {
            match command.spawn() {
                Ok(child) => break child,
                // The binary is being replaced, for example by an upgrade.
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 20 =>
                {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(error) => {
                    return Err(CliError::failed(format!("Cannot start the CLI: {error}")))
                }
            }
        };
        let process_group = child.id().and_then(|id| i32::try_from(id).ok());
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| CliError::failed("CLI stdout is unavailable"))?;
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let stderr_task = child.stderr.take().map(|mut stderr| {
            let tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut chunk = [0u8; 4096];
                while let Ok(read) = stderr.read(&mut chunk).await {
                    if read == 0 {
                        break;
                    }
                    let mut tail = tail.lock().unwrap_or_else(|e| e.into_inner());
                    tail.extend_from_slice(&chunk[..read]);
                    let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
                    tail.drain(..excess);
                }
            })
        });
        Ok(Self {
            child,
            process_group,
            stdin,
            stdout: BufReader::new(stdout),
            line: Vec::new(),
            received: 0,
            stderr_tail,
            stderr_task,
            cancel_message: None,
        })
    }

    /// Write one NDJSON message. A CLI that has already exited is not an error
    /// here; the read side reports what happened.
    pub(super) async fn send(&mut self, message: &Value) -> Result<(), CliError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(CliError::failed("CLI input is already closed"));
        };
        let mut bytes = serde_json::to_vec(message)
            .map_err(|error| CliError::failed(format!("Cannot encode a CLI message: {error}")))?;
        bytes.push(b'\n');
        let written = async {
            stdin.write_all(&bytes).await?;
            stdin.flush().await
        }
        .await;
        match written {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            Err(error) => Err(CliError::failed(format!(
                "Cannot write to the CLI: {error}"
            ))),
        }
    }

    pub(super) fn close_stdin(&mut self) {
        self.stdin = None;
    }

    async fn next_line(&mut self) -> Result<Option<String>, CliError> {
        loop {
            let available =
                self.stdout.fill_buf().await.map_err(|error| {
                    CliError::failed(format!("Cannot read from the CLI: {error}"))
                })?;
            if available.is_empty() {
                if self.line.is_empty() {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.line);
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            let newline = available.iter().position(|&b| b == b'\n');
            let take = newline.map_or(available.len(), |at| at + 1);
            self.received = self.received.saturating_add(take);
            if self.received > MAX_STREAM_BYTES || self.line.len() + take > MAX_LINE_BYTES {
                return Err(CliError::failed("The CLI exceeded the output limit"));
            }
            self.line.extend_from_slice(&available[..take]);
            self.stdout.consume(take);
            if newline.is_some() {
                let line = std::mem::take(&mut self.line);
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
        }
    }

    /// The next JSON object, skipping banners and other non-JSON lines.
    /// `None` means the CLI closed its output.
    pub(super) async fn next_message(&mut self) -> Result<Option<Value>, CliError> {
        while let Some(line) = self.next_line().await? {
            if let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(line.trim()) {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    /// Wait up to `grace` for the process to exit on its own.
    pub(super) async fn wait(&mut self, grace: Duration) -> Option<ExitStatus> {
        tokio::time::timeout(grace, self.child.wait())
            .await
            .ok()
            .and_then(Result::ok)
    }

    /// The redacted tail of stderr.
    pub(super) async fn stderr_tail(&mut self) -> String {
        if let Some(task) = self.stderr_task.take() {
            // A grandchild can hold the pipe open, so do not wait for long.
            let _ = tokio::time::timeout(Duration::from_millis(250), task).await;
        }
        let tail = self.stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
        sanitize_detail(&String::from_utf8_lossy(&tail))
    }

    /// Describe an unexpected end of the CLI.
    pub(super) async fn exit_failure(&mut self, context: &str) -> CliError {
        let status = self.wait(Duration::from_secs(2)).await;
        let stderr = self.stderr_tail().await;
        let status = status.map_or_else(|| "still running".to_string(), |s| s.to_string());
        let detail = format!("{context} ({status}): {stderr}");
        if super::looks_unauthenticated(&stderr) {
            CliError::new(super::CliErrorKind::NotLoggedIn, detail)
        } else {
            CliError::failed(detail)
        }
    }

    /// Run `turn` until `deadline`. On expiry the CLI is asked to stop and the
    /// timeout is reported.
    pub(super) async fn run_until<T>(
        mut self,
        rt: &CliRuntime,
        deadline: Instant,
        turn: impl AsyncFnOnce(&mut Session) -> Result<T, CliError>,
    ) -> Result<T, CliError> {
        let result = tokio::time::timeout_at(deadline, turn(&mut self)).await;
        let result = match result {
            Ok(result) => result,
            Err(_) => Err(timeout_error(rt)),
        };
        if result.is_err() {
            if let Some(cancel) = self.cancel_message.take() {
                let sent = tokio::time::timeout(Duration::from_millis(500), self.send(&cancel));
                if sent.await.is_ok() {
                    // Give the CLI a moment to act on it before the kill.
                    let _ = self.wait(Duration::from_millis(200)).await;
                }
            }
        }
        result
    }

    fn kill_group(&mut self) {
        if let Some(group) = self.process_group.take() {
            // SAFETY: `killpg` takes no pointers. The group was created for this
            // child, so only its own descendants are signalled.
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.kill_group();
    }
}

/// Output of a short non-interactive command.
pub(super) struct Output {
    pub(super) stdout: String,
    pub(super) stderr: String,
    pub(super) success: bool,
}

/// Run a short command such as `--version` and collect its bounded output.
pub(super) async fn run_to_end<S: AsRef<OsStr>>(
    rt: &CliRuntime,
    binary: &Path,
    args: &[S],
    extra_env: &EnvVars,
    deadline: Instant,
) -> Result<Output, CliError> {
    let run = RunDir::create(rt)?;
    let session = Session::spawn(rt, binary, args, extra_env, &run).await?;
    session
        .run_until(rt, deadline, async |session| {
            session.close_stdin();
            let mut stdout = String::new();
            while let Some(line) = session.next_line().await? {
                if stdout.len() + line.len() > 256 * 1024 {
                    return Err(CliError::failed("The CLI exceeded the output limit"));
                }
                stdout.push_str(&line);
            }
            let status = session.wait(Duration::from_secs(5)).await;
            Ok(Output {
                stdout,
                stderr: session.stderr_tail().await,
                success: status.is_some_and(|s| s.success()),
            })
        })
        .await
}
