//! Deleting what Gemini CLI records about a run.
//!
//! Gemini CLI has no setting that turns chat recording off. It writes each
//! conversation and a prompt log below `~/.gemini/tmp/<project>` (and project
//! history below `~/.gemini/history/<project>`), where the project is the
//! working directory. Every run has its own working directory, so its project
//! directories can be removed with it.

use super::process::RUNS_DIR;
use sha2::{Digest as _, Sha256};
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PROJECT_DIRS: &[&str] = &[".gemini/tmp", ".gemini/history"];
/// Names the project a directory belongs to.
const MARKER: &str = ".project_root";
/// A CLI being killed can still finish a write; look again after this long.
const SECOND_PASS: Duration = Duration::from_millis(750);

/// Removes the records of one run when dropped, which covers success, errors,
/// timeouts and cancelled requests. Declare it after the run directory and
/// before the CLI process, so it runs after the process was killed.
pub(super) struct RunRecords(Records);

impl RunRecords {
    pub(super) fn new(home: &Path, cwd: &Path) -> Self {
        let mut cwds = vec![cwd.to_path_buf()];
        if let Ok(resolved) = cwd.canonicalize() {
            if resolved != cwd {
                cwds.push(resolved);
            }
        }
        Self(Records {
            home: home.to_path_buf(),
            cwds,
        })
    }
}

#[derive(Clone)]
struct Records {
    home: PathBuf,
    /// The working directory as passed to the agent and with links resolved.
    cwds: Vec<PathBuf>,
}

impl Records {
    /// Remove this run's project directories, and those of earlier runs whose
    /// run directory is gone (left behind if the API was stopped mid-turn).
    fn sweep(&self) {
        let Ok(home) = self.home.canonicalize() else {
            return;
        };
        let run_roots = [self.home.join(RUNS_DIR), home.join(RUNS_DIR)];
        for relative in PROJECT_DIRS {
            // The CLI can write the home: never follow a link out of it.
            let Ok(base) = self.home.join(relative).canonicalize() else {
                continue;
            };
            if !base.starts_with(&home) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&base) else {
                continue;
            };
            for entry in entries.filter_map(Result::ok) {
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                let name = entry.file_name();
                // Older builds name the directory after a hash of the path.
                let hashed = self.cwds.iter().any(|cwd| {
                    name.to_str()
                        == Some(&hex::encode(Sha256::digest(
                            cwd.as_os_str().as_encoded_bytes(),
                        )))
                });
                let owned = read_marker(&entry.path().join(MARKER)).is_some_and(|project| {
                    self.cwds.contains(&project)
                        || run_roots.iter().any(|runs| {
                            project
                                .strip_prefix(runs)
                                .ok()
                                .and_then(|rest| rest.components().next())
                                .is_some_and(|run| !runs.join(run).exists())
                        })
                });
                if hashed || owned {
                    if let Err(error) = std::fs::remove_dir_all(entry.path()) {
                        tracing::warn!(%error, "Could not remove an AI CLI transcript directory");
                    }
                }
            }
        }
    }
}

/// Read a small regular file without following links or blocking on a pipe.
fn read_marker(path: &Path) -> Option<PathBuf> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(4096).read_to_string(&mut text).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

impl Drop for RunRecords {
    fn drop(&mut self) {
        self.0.sweep();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let records = self.0.clone();
            runtime.spawn(async move {
                tokio::time::sleep(SECOND_PASS).await;
                records.sweep();
            });
        }
    }
}
