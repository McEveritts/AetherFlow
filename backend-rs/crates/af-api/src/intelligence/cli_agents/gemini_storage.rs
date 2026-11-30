//! Deleting what Gemini CLI records about a run.
//!
//! Gemini CLI has no setting that turns chat recording off. It writes each
//! conversation and a prompt log below `~/.gemini/tmp/<project>` (and project
//! history below `~/.gemini/history/<project>`), where the project is the
//! working directory. Every run has its own working directory, so its project
//! directories can be removed with it.
//!
//! The CLI writes this tree while the API deletes from it, so any directory in
//! it can be swapped for a link at any moment. Each directory is therefore
//! opened once, one component at a time and never through a link, and
//! everything below it is reached through that open descriptor, not by its path.

use super::process::RUNS_DIR;
use sha2::{Digest as _, Sha256};
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PROJECT_DIRS: &[[&str; 2]] = &[[".gemini", "tmp"], [".gemini", "history"]];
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

/// An open directory. Lookups go through `/proc/self/fd`, so they start at this
/// very directory, whatever has been renamed or replaced above it since.
struct Dir(File);

impl Dir {
    /// Open a directory; the last component must not be a link.
    fn open(path: &Path) -> io::Result<Self> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
            .map(Self)
    }

    /// The path of a direct entry of this directory.
    fn entry(&self, name: impl AsRef<Path>) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd())).join(name)
    }

    fn child(&self, name: impl AsRef<Path>) -> io::Result<Self> {
        Self::open(&self.entry(name))
    }

    /// The names of the entries that are directories, not links to them.
    fn subdirectories(&self) -> io::Result<Vec<OsString>> {
        Ok(std::fs::read_dir(self.entry("."))?
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name())
            .collect())
    }

    /// Remove an entry and everything below it. A link, also one that has just
    /// replaced the directory, is removed itself and never followed.
    fn remove_tree(&self, name: &OsStr) -> io::Result<()> {
        std::fs::remove_dir_all(self.entry(name))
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
        self.sweep_with(|| {});
    }

    /// [`Self::sweep`], calling `before_remove` between deciding to remove a
    /// directory and removing it.
    fn sweep_with(&self, mut before_remove: impl FnMut()) {
        // The CLI cannot replace its home or anything above it, so this path is
        // the trusted starting point.
        let Ok(real_home) = self.home.canonicalize() else {
            return;
        };
        let Ok(home) = Dir::open(&real_home) else {
            return;
        };
        let run_roots = [self.home.join(RUNS_DIR), real_home.join(RUNS_DIR)];
        for [parent, child] in PROJECT_DIRS {
            let base = match home.child(parent).and_then(|dir| dir.child(child)) {
                Ok(base) => base,
                Err(error) => {
                    if error.kind() != io::ErrorKind::NotFound {
                        tracing::warn!(
                            %error,
                            directory = %format!("{parent}/{child}"),
                            "Not removing AI CLI transcripts: the directory or its parent is not a plain directory"
                        );
                    }
                    continue;
                }
            };
            let Ok(names) = base.subdirectories() else {
                continue;
            };
            for name in names {
                if !self.owns(&base, &name, &run_roots) {
                    continue;
                }
                before_remove();
                match base.remove_tree(&name) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => {
                        tracing::warn!(%error, "Could not remove an AI CLI transcript directory");
                    }
                    _ => {}
                }
            }
        }
    }

    /// Whether the project directory `name` belongs to this run or a gone one.
    fn owns(&self, base: &Dir, name: &OsStr, run_roots: &[PathBuf]) -> bool {
        // Older builds name the directory after a hash of the path.
        let hashed = self.cwds.iter().any(|cwd| {
            name.to_str()
                == Some(&hex::encode(Sha256::digest(
                    cwd.as_os_str().as_encoded_bytes(),
                )))
        });
        hashed
            || base
                .child(name)
                .ok()
                .and_then(|dir| read_marker(&dir.entry(MARKER)))
                .is_some_and(|project| {
                    self.cwds.contains(&project)
                        || run_roots.iter().any(|runs| {
                            project
                                .strip_prefix(runs)
                                .ok()
                                .and_then(|rest| rest.components().next())
                                .is_some_and(|run| !runs.join(run).exists())
                        })
                })
    }
}

/// Read a small regular file without following links or blocking on a pipe.
fn read_marker(path: &Path) -> Option<PathBuf> {
    let file = OpenOptions::new()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    /// A home with the record of a run that is gone, and a look-alike tree
    /// outside it that a swapped link would lead to.
    struct Trees {
        root: PathBuf,
        home: PathBuf,
        outside: PathBuf,
        records: Records,
    }

    impl Trees {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("af-gemini-{}", uuid::Uuid::new_v4()));
            let home = root.join("home");
            let outside = root.join("outside");
            let gone = home.join(RUNS_DIR).join("gone/cwd");
            for base in [home.join(".gemini"), outside.clone()] {
                let record = base.join("tmp/record/chats");
                fs::create_dir_all(&record).unwrap();
                fs::write(record.join("chat.json"), "conversation").unwrap();
                fs::write(base.join("tmp/record").join(MARKER), gone.to_str().unwrap()).unwrap();
            }
            let records = Records {
                home: home.clone(),
                cwds: Vec::new(),
            };
            Self {
                root,
                home,
                outside,
                records,
            }
        }

        fn assert_outside_untouched(&self) {
            for file in ["tmp/record/chats/chat.json", "tmp/record/.project_root"] {
                assert!(self.outside.join(file).exists(), "{file} was removed");
            }
        }
    }

    impl Drop for Trees {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn an_ancestor_swapped_for_a_link_before_removal_does_not_redirect_it() {
        // Each ancestor of the record, up to the home's own entry.
        for (swapped, target) in [(".gemini", ""), (".gemini/tmp", "tmp")] {
            let trees = Trees::new();
            let ancestor = trees.home.join(swapped);
            let moved = trees.home.join("moved");
            let mut swaps = 0;
            trees.records.sweep_with(|| {
                swaps += 1;
                fs::rename(&ancestor, &moved).unwrap();
                symlink(trees.outside.join(target), &ancestor).unwrap();
            });
            assert_eq!(swaps, 1, "{swapped}");
            trees.assert_outside_untouched();
            // The directory that was checked is the one that was removed.
            let record = if swapped == ".gemini" {
                "tmp/record"
            } else {
                "record"
            };
            assert!(!moved.join(record).exists(), "{swapped}");
        }
    }

    #[test]
    fn a_record_swapped_for_a_link_before_removal_loses_only_the_link() {
        let trees = Trees::new();
        let record = trees.home.join(".gemini/tmp/record");
        trees.records.sweep_with(|| {
            fs::rename(&record, trees.home.join("moved")).unwrap();
            symlink(trees.outside.join("tmp/record"), &record).unwrap();
        });
        trees.assert_outside_untouched();
        assert!(fs::symlink_metadata(&record).is_err());
    }

    #[test]
    fn links_in_the_record_path_are_never_followed() {
        for linked in [".gemini", ".gemini/tmp"] {
            let trees = Trees::new();
            let path = trees.home.join(linked);
            fs::remove_dir_all(&path).unwrap();
            let target = if linked == ".gemini" { "" } else { "tmp" };
            symlink(trees.outside.join(target), &path).unwrap();
            trees.records.sweep();
            trees.assert_outside_untouched();
        }
        // Links inside a record are removed, not followed.
        let trees = Trees::new();
        symlink(
            &trees.outside,
            trees.home.join(".gemini/tmp/record/chats/link"),
        )
        .unwrap();
        trees.records.sweep();
        trees.assert_outside_untouched();
        assert!(!trees.home.join(".gemini/tmp/record").exists());
    }
}
