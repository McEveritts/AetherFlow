use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RuntimeFilter {
    None,
    Plex,
    MediaServer,
    Silo,
    Nextcloud,
    Paperless,
    Calibre,
    Copyparty,
    BulkPayload(&'static [&'static str]),
    Gokapi,
    CodeServer,
    Changedetection,
}

// Keep in sync with DISPATCHARR_EXCLUDES in packages/lib/state_restore.sh
const DISPATCHARR_DATA_EXCLUDES: &[&str] = &[
    "media/cached_epg",
    "media/cached_m3u",
    "cache",
    "logo_cache",
    "logs",
    "backups",
    "recordings",
];

// The IDE user's home (/var/lib/code-server) is writable anywhere by the IDE user: workspaces,
// toolchains, extensions and editor caches can exceed the snapshot ceiling. Snapshot an
// allowlist of editor state only (excluded entries stay live on restore); the installer keeps
// its own backup of data/ and config.yaml.
fn code_server_excludes(relative: &Path, name: &str) -> bool {
    let parent = relative.parent().unwrap_or(Path::new(""));
    if parent == Path::new("") {
        !matches!(name, "data" | ".config" | "extensions")
    } else if parent == Path::new("data") {
        !matches!(name, "User" | "Machine")
    } else if parent == Path::new("data/User") {
        !matches!(
            name,
            "settings.json" | "keybindings.json" | "tasks.json" | "snippets"
        )
    } else if parent == Path::new(".config") {
        name != "code-server"
    } else if parent == Path::new("extensions") {
        !matches!(name, "extensions.json" | ".obsolete")
    } else {
        false
    }
}

impl RuntimeFilter {
    pub(super) fn for_target(package: &str, target: &Path, root: Option<&Path>) -> Self {
        let logical = target
            .strip_prefix(root.unwrap_or(Path::new("/")))
            .unwrap_or(target)
            .to_str();
        match (package, logical) {
            ("plex", Some("var/lib/plexmediaserver")) => Self::Plex,
            ("jellyfin", Some("var/lib/jellyfin"))
            | ("emby", Some("var/lib/emby" | "var/lib/emby-server")) => Self::MediaServer,
            ("silo", Some("var/lib/silo")) => Self::Silo,
            ("nextcloud", Some("var/www/nextcloud" | "var/www/html/nextcloud")) => Self::Nextcloud,
            ("paperless-ngx", Some("var/lib/paperless")) => Self::Paperless,
            ("calibreweb", Some("var/lib/calibre-library")) => Self::Calibre,
            // Regenerable EPG/M3U/logo caches, logs, rotating backups and DVR recordings
            // can grow past the snapshot ceiling; keep the ownership marker, plugins,
            // logos and uploads.
            ("dispatcharr", Some("var/lib/dispatcharr")) => {
                Self::BulkPayload(DISPATCHARR_DATA_EXCLUDES)
            }
            // The Python venv (torch + sentence-transformers) and build-time frontend
            // node_modules exceed the 2 GiB ceiling; installpackage-dispatcharr keeps
            // its own atomic /opt/dispatcharr.af-backup.*/app rollback copy.
            ("dispatcharr", Some("opt/dispatcharr")) => {
                Self::BulkPayload(&["env", "frontend/node_modules"])
            }
            ("copyparty", Some("var/lib/copyparty")) => Self::Copyparty,
            // Downloaded media, photo originals, model weights and ML caches are
            // operator payloads that installers never migrate; keep app state only.
            ("ntfy", Some("var/lib/ntfy")) => Self::BulkPayload(&["attachments"]),
            ("metube", Some("var/lib/metube")) => Self::BulkPayload(&["downloads", "temp"]),
            ("photoprism", Some("var/lib/photoprism")) => Self::BulkPayload(&[
                "originals",
                "import",
                "storage/cache",
                "storage/backup",
                "storage/backups",
            ]),
            // ~1 GB of bundled binaries/libs/assets; stage_app_archive keeps /opt/photoprism.af-backup.*.
            ("photoprism", Some("opt/photoprism")) => Self::BulkPayload(&["bin", "lib", "assets"]),
            ("ollama", Some("var/lib/ollama")) => Self::BulkPayload(&["models"]),
            // Multi-GB CUDA/ROCm runtimes exceed the snapshot ceiling; the installer's
            // stage_app_archive already keeps a full rollback copy of /opt/ollama.
            ("ollama", Some("opt/ollama")) => Self::BulkPayload(&["bin", "lib"]),
            ("open-webui", Some("var/lib/open-webui")) => Self::BulkPayload(&["cache", "uploads"]),
            // The venv (torch + ~290 wheels) and bundled CPython exceed the ceiling;
            // the installer keeps its own /opt/open-webui.af-backup.* rollback copy.
            ("open-webui", Some("opt/open-webui")) => Self::BulkPayload(&[".venv", "python"]),
            // Plaintext bootstrap admin password must never enter a snapshot.
            ("open-webui", Some("etc/open-webui")) => Self::BulkPayload(&[".bootstrap-admin.env"]),
            ("gokapi", Some("var/lib/gokapi")) => Self::Gokapi,
            ("vikunja", Some("var/lib/vikunja")) => Self::BulkPayload(&["files"]),
            ("code-server", Some("var/lib/code-server")) => Self::CodeServer,
            ("kiwix", Some("var/lib/kiwix")) => Self::BulkPayload(&["zim"]),
            ("mediamtx", Some("var/lib/mediamtx")) => Self::BulkPayload(&["recordings"]),
            ("bookstack", Some("var/lib/bookstack")) => {
                Self::BulkPayload(&["storage-uploads", "public-uploads", "backups"])
            }
            ("bookstack", Some("var/www/bookstack")) => {
                Self::BulkPayload(&["storage/uploads", "public/uploads"])
            }
            ("stirling-pdf", Some("var/lib/stirling-pdf")) => Self::BulkPayload(&[
                "storage",
                "tmp",
                "pipeline/watchedFolders",
                "pipeline/finishedFolders",
                "logs",
            ]),
            ("kapowarr", Some("var/lib/kapowarr")) => Self::BulkPayload(&["temp_downloads"]),
            ("homebox", Some("var/lib/homebox")) => Self::BulkPayload(&["data"]),
            ("readeck", Some("var/lib/readeck")) => Self::BulkPayload(&["bookmarks"]),
            // Plaintext bootstrap/legacy admin password files must never enter a snapshot.
            ("dagu", Some("var/lib/dagu")) => Self::BulkPayload(&[
                "logs",
                "data/dag-runs",
                "data/artifacts",
                "initial-admin.password",
            ]),
            ("dagu", Some("etc/dagu")) => Self::BulkPayload(&[".initial-admin.password"]),
            ("stirling-pdf", Some("etc/stirling-pdf")) => {
                Self::BulkPayload(&["initial-admin-credentials.txt"])
            }
            ("tuwunel", Some("var/lib/tuwunel")) => Self::BulkPayload(&["media"]),
            // Game-server worlds, backups, downloaded binaries and caches can be many GB.
            ("pufferpanel", Some("var/lib/pufferpanel")) => {
                Self::BulkPayload(&["servers", "backups", "cache", "binaries"])
            }
            ("changedetection", Some("var/lib/changedetection")) => Self::Changedetection,
            // Regenerable previews/transcodes and scraped image blobs can be many GB;
            // the installer backs up stash-go.sqlite itself before migrations.
            ("stash", Some("var/lib/stash")) => Self::BulkPayload(&["generated", "cache", "blobs"]),
            // Trilium's own rotating database backups duplicate document.db.
            ("trilium", Some("var/lib/trilium")) => Self::BulkPayload(&["backup", "log"]),
            ("mylar3", Some("var/lib/mylar3")) => Self::BulkPayload(&["cache", "logs"]),
            _ => Self::None,
        }
    }

    pub(super) fn excludes(self, relative: &Path, is_dir: bool) -> bool {
        let name = relative
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        match self {
            Self::None => false,
            Self::Plex => {
                relative.parent()
                    == Some(Path::new("Library/Application Support/Plex Media Server"))
                    && matches!(
                        name,
                        "Cache"
                            | "Media"
                            | "Metadata"
                            | "Codecs"
                            | "Crash Reports"
                            | "Diagnostics"
                            | "Logs"
                            | "Updates"
                    )
            }
            Self::MediaServer => {
                is_dir
                    && matches!(
                        name.to_ascii_lowercase().as_str(),
                        "cache"
                            | ".cache"
                            | "transcodes"
                            | "transcoding-temp"
                            | "metadata"
                            | "trickplay"
                            | "subtitles"
                            | "attachments"
                            | "keyframes"
                            | "backups"
                            | "sqlitebackups"
                            | "log"
                            | "logs"
                    )
            }
            Self::Silo => matches!(
                name.to_ascii_lowercase().as_str(),
                "cache" | "downloads" | "transcode" | "transcodes" | "log" | "logs"
            ),
            Self::Nextcloud => {
                relative.components().count() == 1
                    && relative.file_name().is_some_and(|n| {
                        let bytes = n.as_encoded_bytes();
                        bytes == b"data" || bytes.starts_with(b"updater-")
                    })
            }
            Self::Paperless => {
                relative == Path::new("media") || relative == Path::new("data/index")
            }
            Self::Calibre => {
                !is_dir
                    && !is_receipt_file_name(name)
                    && !matches!(
                        relative
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .map(str::to_ascii_lowercase)
                            .as_deref(),
                        Some(
                            "db" | "db-wal"
                                | "db-shm"
                                | "json"
                                | "conf"
                                | "ini"
                                | "yaml"
                                | "yml"
                                | "toml"
                                | "cfg"
                        )
                    )
            }
            // User uploads live in files/; hist/<volume>/{th,ac} are regenerable
            // thumbnail and transcode caches. Keep up2k databases and config.
            Self::Copyparty => {
                relative == Path::new("files")
                    || (is_dir
                        && matches!(name, "th" | "ac")
                        && relative.components().count() == 3
                        && relative.starts_with("hist"))
            }
            Self::BulkPayload(paths) => paths.iter().any(|path| relative == Path::new(path)),
            Self::CodeServer => code_server_excludes(relative, name),
            // Per-watch <uuid>/ dirs hold unbounded history snapshots, screenshots and fetched
            // HTML; keep only the watch/tag definitions and the history index.
            Self::Changedetection => {
                let mut components = relative.components();
                let first = components
                    .next()
                    .and_then(|c| c.as_os_str().to_str())
                    .unwrap_or_default();
                let depth = relative.components().count();
                is_uuid_like(first)
                    && depth >= 2
                    && !(depth == 2
                        && !is_dir
                        && matches!(name, "watch.json" | "tag.json" | "history.txt"))
            }
            // Shared upload blobs (40-hex SHA1 names, chunk-<uuid>) sit beside the
            // SQLite database in data/; keep any SQLite DB and its journals.
            Self::Gokapi => {
                !is_dir
                    && relative.parent() == Some(Path::new("data"))
                    && !is_gokapi_sqlite_name(name)
            }
        }
    }
}

fn is_uuid_like(name: &str) -> bool {
    name.len() == 36
        && name.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn is_gokapi_sqlite_name(name: &str) -> bool {
    let base = ["-wal", "-shm", "-journal"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .unwrap_or(name);
    name.starts_with("gokapi.sqlite")
        || [".sqlite", ".sqlite3", ".db"]
            .iter()
            .any(|ext| base.ends_with(ext))
}

pub(crate) const DEFAULT_MAX_SNAPSHOT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(crate) const SNAPSHOT_RESERVE_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) fn configured_max_snapshot_bytes() -> Result<u64, String> {
    std::env::var("AETHERFLOW_MAX_SNAPSHOT_BYTES")
        .ok()
        .map(|raw| {
            raw.parse::<u64>()
                .map_err(|_| "Invalid AETHERFLOW_MAX_SNAPSHOT_BYTES".to_owned())
        })
        .transpose()
        .map(|opt| opt.unwrap_or(DEFAULT_MAX_SNAPSHOT_BYTES))
}

pub(crate) fn snapshot_filesystem_capacity(path: &Path) -> Result<(u64, u64), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        let mut check_path = path.to_path_buf();
        while std::fs::symlink_metadata(&check_path).is_err() {
            let Some(parent) = check_path.parent() else {
                break;
            };
            if parent.as_os_str().is_empty() {
                break;
            }
            check_path = parent.to_path_buf();
        }
        let dev = std::fs::metadata(&check_path)
            .map(|meta| meta.dev())
            .map_err(|err| {
                format!(
                    "Cannot inspect snapshot staging filesystem {}: {err}",
                    check_path.display()
                )
            })?;
        let c_path = std::ffi::CString::new(check_path.as_os_str().as_bytes())
            .map_err(|err| err.to_string())?;
        let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c_path.as_ptr(), &mut vfs) } != 0 {
            return Err(format!(
                "Cannot check snapshot staging filesystem: {}",
                std::io::Error::last_os_error()
            ));
        }
        #[allow(clippy::unnecessary_cast)]
        let block_size = if vfs.f_frsize > 0 {
            vfs.f_frsize as u64
        } else {
            vfs.f_bsize as u64
        };
        #[allow(clippy::unnecessary_cast)]
        let available = (vfs.f_bavail as u64).saturating_mul(block_size);
        #[cfg(test)]
        let available = if std::env::var_os("AETHERFLOW_TEST_FORCE_DISK_FULL").is_some() {
            0
        } else {
            available
        };
        Ok((dev, available))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok((0, u64::MAX))
    }
}

pub(crate) fn ensure_snapshot_free_space(needed_bytes: u64, available: u64) -> Result<(), String> {
    if needed_bytes.saturating_add(SNAPSHOT_RESERVE_BYTES) > available {
        return Err(format!(
            "Insufficient disk space to snapshot: need {needed_bytes} bytes plus {SNAPSHOT_RESERVE_BYTES} bytes reserved, available {available} bytes"
        ));
    }
    Ok(())
}

pub(super) fn preflight_runtime_snapshot(
    package: &str,
    root: Option<&Path>,
    staging: &Path,
    targets: &[(PathBuf, RuntimeTargetKind)],
) -> Result<SnapshotBudget, String> {
    let limit = configured_max_snapshot_bytes()?;

    fn scan_fd(
        curr_fd: std::os::fd::RawFd,
        target: &Path,
        rel: &Path,
        filter: RuntimeFilter,
        bytes: &mut u64,
        limit: u64,
        depth: usize,
    ) -> Result<(), String> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        if depth > super::runtime_snapshot::MAX_RESTORE_WALK_DEPTH {
            return Err(super::runtime_snapshot::format_depth_exceeded_error(
                target,
                rel,
                depth,
                super::runtime_snapshot::DepthErrorPhase::Capture,
            ));
        }
        let names = super::runtime_snapshot::read_dir_names_at(curr_fd).map_err(|e| {
            format!(
                "Failed to read dir {}: {e}",
                super::runtime_snapshot::clip_path_for_error(&target.join(rel))
            )
        })?;
        for fname in names {
            if fname.to_string_lossy().contains(".af-backup.") {
                continue;
            }
            let child_rel = rel.join(&fname);
            let st = super::runtime_snapshot::fstatat_nofollow(curr_fd, &fname).map_err(|e| {
                format!(
                    "Failed to stat {}: {e}",
                    super::runtime_snapshot::clip_path_for_error(&target.join(&child_rel))
                )
            })?;
            let ftype = st.st_mode & libc::S_IFMT;
            let is_dir = ftype == libc::S_IFDIR;
            if filter.excludes(&child_rel, is_dir) {
                continue;
            }
            if is_dir {
                let c_name = super::runtime_snapshot::cstr_from_os_io(&fname)
                    .map_err(|e| format!("Invalid entry name {}: {e}", fname.to_string_lossy()))?;
                let sub_raw = unsafe {
                    libc::openat(
                        curr_fd,
                        c_name.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if sub_raw < 0 {
                    return Err(format!(
                        "Failed to open dir {}: {}",
                        super::runtime_snapshot::clip_path_for_error(&target.join(&child_rel)),
                        std::io::Error::last_os_error()
                    ));
                }
                let sub_fd = unsafe { OwnedFd::from_raw_fd(sub_raw) };
                scan_fd(
                    sub_fd.as_raw_fd(),
                    target,
                    &child_rel,
                    filter,
                    bytes,
                    limit,
                    depth + 1,
                )?;
            } else if ftype == libc::S_IFREG {
                // Charge logical size, counting sparse and reflinkable files conservatively.
                *bytes = bytes.saturating_add(st.st_size.max(0) as u64);
                if *bytes > limit {
                    return Err(format!(
                        "Runtime snapshot exceeds the {limit}-byte copy ceiling (at least {bytes} bytes at {})",
                        super::runtime_snapshot::clip_path_for_error(&target.join(&child_rel))
                    ));
                }
            }
        }
        Ok(())
    }

    let mut bytes = 0_u64;
    for (target, _) in targets {
        verify_no_symlink_ancestors_with_root(target, root)?;
        match std::fs::symlink_metadata(target) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("Failed to stat {}: {err}", target.display())),
            Ok(meta) => {
                if meta.is_dir() {
                    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
                    let c_target = super::runtime_snapshot::cstr_from_os_io(target.as_os_str())
                        .map_err(|e| format!("Invalid target path {}: {e}", target.display()))?;
                    let root_raw = unsafe {
                        libc::open(
                            c_target.as_ptr(),
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                        )
                    };
                    if root_raw < 0 {
                        return Err(format!(
                            "Failed to open dir {}: {}",
                            target.display(),
                            std::io::Error::last_os_error()
                        ));
                    }
                    let root_fd = unsafe { OwnedFd::from_raw_fd(root_raw) };
                    scan_fd(
                        root_fd.as_raw_fd(),
                        target,
                        Path::new(""),
                        RuntimeFilter::for_target(package, target, root),
                        &mut bytes,
                        limit,
                        0,
                    )?;
                } else if meta.is_file() {
                    bytes = bytes.saturating_add(meta.len());
                    if bytes > limit {
                        return Err(format!(
                            "Runtime snapshot exceeds the {limit}-byte copy ceiling (at least {bytes} bytes at {})",
                            super::runtime_snapshot::clip_path_for_error(target)
                        ));
                    }
                }
            }
        }
    }

    #[cfg(unix)]
    let limit = {
        let (_dev, available) = snapshot_filesystem_capacity(staging)?;
        ensure_snapshot_free_space(bytes, available)?;
        limit.min(available - SNAPSHOT_RESERVE_BYTES)
    };
    Ok(SnapshotBudget::new(limit))
}

#[derive(Debug)]
pub(crate) struct SnapshotBudget {
    remaining: u64,
}

impl SnapshotBudget {
    pub(crate) fn new(remaining: u64) -> Self {
        Self { remaining }
    }

    pub(crate) fn remaining(&self) -> u64 {
        self.remaining
    }

    pub(crate) fn charge(&mut self, path: &Path, size: u64) -> Result<(), String> {
        self.remaining = self.remaining.checked_sub(size).ok_or_else(|| {
            format!(
                "Runtime data changed after snapshot preflight and exceeded the copy budget at {}",
                path.display()
            )
        })?;
        Ok(())
    }
}

/// Applies the live owner/mode to parents created by `retain_exclusions_fd`, deepest first,
/// directly on their already-open O_DIRECTORY|O_NOFOLLOW file descriptors.
fn apply_created_parent_metadata_fds(
    created: Vec<(std::os::fd::OwnedFd, u32, u32, u32)>,
) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    for (dir_fd, uid, gid, mode) in created.into_iter().rev() {
        super::runtime_snapshot::apply_fd_owner_and_mode(dir_fd.as_raw_fd(), uid, gid, mode)?;
    }
    Ok(())
}

impl CommittedSwap {
    pub(super) fn retain_exclusions_fd(
        &mut self,
        old_root_fd: std::os::fd::RawFd,
        target_root_fd: std::os::fd::RawFd,
        filter: RuntimeFilter,
    ) -> std::io::Result<()> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
        use std::path::Component;

        if filter == RuntimeFilter::None {
            return Ok(());
        }

        fn ensure_target_parent_fd(
            old_root_fd: RawFd,
            target_root_fd: RawFd,
            relative: &Path,
            created_parents: &mut Vec<(OwnedFd, u32, u32, u32)>,
        ) -> std::io::Result<OwnedFd> {
            let dup_target = unsafe { libc::fcntl(target_root_fd, libc::F_DUPFD_CLOEXEC, 0) };
            if dup_target < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let dup_old = unsafe { libc::fcntl(old_root_fd, libc::F_DUPFD_CLOEXEC, 0) };
            if dup_old < 0 {
                let err = std::io::Error::last_os_error();
                unsafe { libc::close(dup_target) };
                return Err(err);
            }
            let mut cur_target = unsafe { OwnedFd::from_raw_fd(dup_target) };
            let mut cur_old = unsafe { OwnedFd::from_raw_fd(dup_old) };

            for component in relative.components() {
                match component {
                    Component::CurDir => continue,
                    Component::Normal(part) => {
                        let c_part = super::runtime_snapshot::cstr_from_os_io(part)?;
                        let old_sub_raw = unsafe {
                            libc::openat(
                                cur_old.as_raw_fd(),
                                c_part.as_ptr(),
                                libc::O_RDONLY
                                    | libc::O_DIRECTORY
                                    | libc::O_NOFOLLOW
                                    | libc::O_CLOEXEC,
                            )
                        };
                        if old_sub_raw < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        cur_old = unsafe { OwnedFd::from_raw_fd(old_sub_raw) };

                        let next_raw = unsafe {
                            libc::openat(
                                cur_target.as_raw_fd(),
                                c_part.as_ptr(),
                                libc::O_RDONLY
                                    | libc::O_DIRECTORY
                                    | libc::O_NOFOLLOW
                                    | libc::O_CLOEXEC,
                            )
                        };
                        if next_raw >= 0 {
                            cur_target = unsafe { OwnedFd::from_raw_fd(next_raw) };
                            continue;
                        }
                        let open_err = std::io::Error::last_os_error();
                        if open_err.kind() != std::io::ErrorKind::NotFound {
                            return Err(std::io::Error::other(format!(
                                "Restored snapshot has a non-directory or symlink at {}: {}",
                                part.to_string_lossy(),
                                open_err
                            )));
                        }
                        if unsafe { libc::mkdirat(cur_target.as_raw_fd(), c_part.as_ptr(), 0o700) }
                            != 0
                        {
                            return Err(std::io::Error::last_os_error());
                        }
                        #[cfg(test)]
                        {
                            if let Ok(guard) =
                                super::runtime_snapshot::RETAIN_AFTER_PARENT_MKDIR_HOOK.lock()
                            {
                                if let Some(hook) = guard.as_ref() {
                                    hook(cur_target.as_raw_fd(), part);
                                }
                            }
                        }
                        let created_raw = unsafe {
                            libc::openat(
                                cur_target.as_raw_fd(),
                                c_part.as_ptr(),
                                libc::O_RDONLY
                                    | libc::O_DIRECTORY
                                    | libc::O_NOFOLLOW
                                    | libc::O_CLOEXEC,
                            )
                        };
                        if created_raw < 0 {
                            let err = std::io::Error::last_os_error();
                            super::runtime_snapshot::remove_created_dir_if_owned(
                                cur_target.as_raw_fd(),
                                part,
                                unsafe { libc::geteuid() },
                            );
                            return Err(err);
                        }
                        let created_fd = unsafe { OwnedFd::from_raw_fd(created_raw) };
                        let euid = unsafe { libc::geteuid() };
                        let remove_if_same_inode = |expected_dev: u64, expected_ino: u64| {
                            if let Ok(cur) = super::runtime_snapshot::fstatat_nofollow(
                                cur_target.as_raw_fd(),
                                part,
                            ) {
                                if cur.st_dev == expected_dev && cur.st_ino == expected_ino {
                                    let _ = super::runtime_snapshot::unlinkat_fd(
                                        cur_target.as_raw_fd(),
                                        part,
                                        true,
                                    );
                                }
                            }
                        };
                        let mut created_st =
                            super::runtime_snapshot::fstat_fd(created_fd.as_raw_fd())?;
                        let created_dev = created_st.st_dev;
                        let created_ino = created_st.st_ino;
                        let cur_mode = created_st.st_mode & 0o7777;
                        if (created_st.st_mode & libc::S_IFMT) != libc::S_IFDIR
                            || created_st.st_uid != euid
                            || (cur_mode & !libc::S_ISGID) != 0o700
                        {
                            remove_if_same_inode(created_dev, created_ino);
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                format!(
                                    "Created target parent {} failed ownership/mode verification",
                                    part.to_string_lossy()
                                ),
                            ));
                        }
                        if cur_mode != 0o700 {
                            if unsafe { libc::fchmod(created_fd.as_raw_fd(), 0o700) } != 0 {
                                let err = std::io::Error::last_os_error();
                                remove_if_same_inode(created_dev, created_ino);
                                return Err(err);
                            }
                            created_st =
                                match super::runtime_snapshot::fstat_fd(created_fd.as_raw_fd()) {
                                    Ok(s) => s,
                                    Err(e) => {
                                        remove_if_same_inode(created_dev, created_ino);
                                        return Err(e);
                                    }
                                };
                        }
                        let is_empty = match super::runtime_snapshot::read_dir_names_at(
                            created_fd.as_raw_fd(),
                        ) {
                            Ok(names) => names.is_empty(),
                            Err(e) => {
                                remove_if_same_inode(created_dev, created_ino);
                                return Err(e);
                            }
                        };
                        if (created_st.st_mode & libc::S_IFMT) != libc::S_IFDIR
                            || created_st.st_uid != euid
                            || (created_st.st_mode & 0o7777) != 0o700
                            || !is_empty
                        {
                            remove_if_same_inode(created_dev, created_ino);
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                format!(
                                    "Created target parent {} failed post-check verification",
                                    part.to_string_lossy()
                                ),
                            ));
                        }
                        let old_st = super::runtime_snapshot::fstat_fd(cur_old.as_raw_fd())?;
                        let dup_created = unsafe {
                            libc::fcntl(created_fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0)
                        };
                        if dup_created < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        created_parents.push((
                            unsafe { OwnedFd::from_raw_fd(dup_created) },
                            old_st.st_uid,
                            old_st.st_gid,
                            old_st.st_mode,
                        ));
                        cur_target = created_fd;
                    }
                    _ => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!("Unsafe path component in {}", relative.display()),
                        ));
                    }
                }
            }
            Ok(cur_target)
        }

        #[allow(clippy::too_many_arguments)]
        fn walk_fd(
            old_root_fd: RawFd,
            curr_old_fd: RawFd,
            target_root_fd: RawFd,
            swap: &mut CommittedSwap,
            relative: &Path,
            filter: RuntimeFilter,
            created_parents: &mut Vec<(OwnedFd, u32, u32, u32)>,
            depth: usize,
        ) -> std::io::Result<()> {
            if depth > super::runtime_snapshot::MAX_RESTORE_WALK_DEPTH {
                return Err(std::io::Error::other(
                    super::runtime_snapshot::format_depth_exceeded_error(
                        &swap.target_path,
                        relative,
                        depth,
                        super::runtime_snapshot::DepthErrorPhase::PostSwap,
                    ),
                ));
            }
            for fname in super::runtime_snapshot::read_dir_names_at(curr_old_fd)? {
                let st = super::runtime_snapshot::fstatat_nofollow(curr_old_fd, &fname)?;
                let is_dir = (st.st_mode & libc::S_IFMT) == libc::S_IFDIR;
                let child = relative.join(&fname);
                if filter.excludes(&child, is_dir) {
                    let target_parent_fd = ensure_target_parent_fd(
                        old_root_fd,
                        target_root_fd,
                        relative,
                        created_parents,
                    )?;
                    // Listed before the move, so a revert can never miss a payload.
                    swap.retained.push(child.clone());
                    super::runtime_snapshot::renameat_noreplace_fd(
                        curr_old_fd,
                        &fname,
                        target_parent_fd.as_raw_fd(),
                        &fname,
                    )
                    .map_err(|e| {
                        // A stale lookup can show either end wrongly, so the directory listing
                        // has to agree too.
                        let is_payload = |dir_fd| {
                            super::runtime_snapshot::entry_id(dir_fd, &fname)
                                .map(|id| id == Some((st.st_dev, st.st_ino)))
                        };
                        if matches!(is_payload(curr_old_fd), Ok(true))
                            && matches!(is_payload(target_parent_fd.as_raw_fd()), Ok(false))
                            && super::runtime_snapshot::read_dir_names_at(curr_old_fd)
                                .is_ok_and(|names| names.contains(&fname))
                        {
                            swap.retained.pop(); // It certainly never moved.
                        }
                        if e.kind() == std::io::ErrorKind::AlreadyExists {
                            std::io::Error::other(format!(
                                "Conflicting snapshot payload at {}",
                                swap.target_path.join(&child).display()
                            ))
                        } else {
                            e
                        }
                    })?;
                } else if is_dir {
                    let c_name = super::runtime_snapshot::cstr_from_os_io(&fname)?;
                    let sub_raw = unsafe {
                        libc::openat(
                            curr_old_fd,
                            c_name.as_ptr(),
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                        )
                    };
                    if sub_raw < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    let sub_fd = unsafe { OwnedFd::from_raw_fd(sub_raw) };
                    walk_fd(
                        old_root_fd,
                        sub_fd.as_raw_fd(),
                        target_root_fd,
                        swap,
                        &child,
                        filter,
                        created_parents,
                        depth + 1,
                    )?;
                }
            }
            Ok(())
        }

        let mut created_parents = Vec::new();
        walk_fd(
            old_root_fd,
            old_root_fd,
            target_root_fd,
            self,
            Path::new(""),
            filter,
            &mut created_parents,
            0,
        )?;
        apply_created_parent_metadata_fds(created_parents)?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn retain_exclusions(&mut self, filter: RuntimeFilter) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        if filter == RuntimeFilter::None {
            return Ok(());
        }
        let Some(old) = self.old_path.clone() else {
            return Ok(());
        };
        let Ok(old_fd) = super::runtime_snapshot::open_dir_chain_nofollow(&old, None, false) else {
            return Ok(());
        };
        let target_fd =
            super::runtime_snapshot::open_dir_chain_nofollow(&self.target_path, None, false)
                .map_err(std::io::Error::other)?;
        self.retain_exclusions_fd(old_fd.as_raw_fd(), target_fd.as_raw_fd(), filter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (PathBuf, crate::PackageExecutionEnv) {
        let root = std::env::temp_dir().join(format!("af-runtime-filter-{}", uuid::Uuid::new_v4()));
        let env = crate::PackageExecutionEnv {
            fs_root: Some(root.join("host")),
            temp_dir: root.join("staging"),
            recovery_root: Some(root.join("recovery")),
            ..Default::default()
        };
        (root, env)
    }

    #[tokio::test]
    async fn capture_runs_off_runtime_thread_and_restore_preserves_excluded_payloads() {
        let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
        for (package, logical, kept, excluded) in [
            ("plex", "var/lib/plexmediaserver",
             &["Library/Application Support/Plex Media Server/Preferences.xml",
               "Library/Application Support/Plex Media Server/Plug-in Support/Databases/library.db"][..],
             &["Library/Application Support/Plex Media Server/Cache/data",
               "Library/Application Support/Plex Media Server/Metadata/poster"][..]),
            (
                "jellyfin",
                "var/lib/jellyfin",
                &[
                    "data/library.db",
                    "data/jellyfin.db",
                    "plugins/Plugin.dll",
                    "root/default/Movies/options.xml",
                    ".aspnet/DataProtection-Keys/key.xml",
                ][..],
                &[
                    "cache/data",
                    ".cache/mesa_shader_cache/blob",
                    "data/transcodes/stream",
                    "data/transcoding-temp/seg0.ts",
                    "metadata/library/poster.jpg",
                    "data/trickplay/item/320-10/0.jpg",
                    "data/subtitles/ab/track.sup",
                    "data/attachments/ab/font.ttf",
                    "data/keyframes/item.json",
                    "data/backups/jellyfin-backup.zip",
                    "data/SQLiteBackups/jellyfin.db.bak",
                    "logs/log",
                ][..],
            ),
            (
                "emby",
                "var/lib/emby-server",
                &["config/system.xml"],
                &[
                    "metadata/poster",
                    "data/subtitles/track.srt",
                    "data/attachments/font.ttf",
                    "transcoding-temp/seg0.ts",
                    "backups/emby-backup.tar",
                    "log/log",
                ],
            ),
            (
                "silo",
                "var/lib/silo",
                &[
                    "config/silo.json",
                    "plugins/custom/plugin.so",
                    "artwork/poster.jpg",
                ],
                &[
                    "downloads/movie.mkv",
                    "transcode/seg0.ts",
                    "cache/thumb.webp",
                    "logs/silo.log",
                ],
            ),
            ("nextcloud", "var/www/nextcloud", &["config/config.php", "apps/example/appinfo/info.xml"], &["data/user/file", "updater-123/archive"]),
            ("paperless-ngx", "var/lib/paperless", &["data/db.sqlite3"], &["media/archive.pdf", "data/index/data"]),
            ("calibreweb", "var/lib/calibre-library", &["metadata.db", "app.db", "gdrive.db", "app.json"], &["Author/Title/book.epub", "Author/Title/book.pdf"]),
            ("copyparty", "var/lib/copyparty", &["hist/files-abc/up2k.db", ".config/copyparty/sessions.db", "files-note/th/keep"], &["files/video.mkv", "hist/files-abc/th/ab/thumb.webp", "hist/files-abc/ac/ab/song.opus"]),
            ("ntfy", "var/lib/ntfy", &["cache.db", "user.db", "user.db-wal"], &["attachments/abc123"]),
            ("metube", "var/lib/metube", &[".metube/queue", "operator.env"], &["downloads/video.mkv", "temp/part.tmp"]),
            ("photoprism", "var/lib/photoprism", &["storage/index.db", "storage/sidecar/a.yml"], &["originals/a.jpg", "import/b.jpg", "storage/cache/thumbnails/c.jpg", "storage/backup/sqlite/2026-12-19.sql", "storage/backups/sqlite/2026-12-17.sql"]),
            ("photoprism", "opt/photoprism", &["LICENSE"], &["bin/photoprism", "lib/libtensorflow.so", "assets/static/app.js"]),
            ("ollama", "var/lib/ollama", &[".ollama/id_ed25519"], &["models/blobs/sha256-abc"]),
            ("ollama", "opt/ollama", &["LICENSE"], &["bin/ollama", "lib/ollama/cuda_v13/libcublasLt.so.13"]),
            ("open-webui", "var/lib/open-webui", &["webui.db", "vector_db/chroma.sqlite3"], &["cache/embedding/model.bin", "uploads/doc.pdf"]),
            ("open-webui", "opt/open-webui", &["LICENSE"], &[".venv/lib/python3.12/site-packages/torch/lib/libtorch_cpu.so", "python/bin/python3"]),
            ("open-webui", "etc/open-webui", &["open-webui.env"], &[".bootstrap-admin.env"]),
            ("vikunja", "var/lib/vikunja", &["vikunja.db", "vikunja.db-wal"], &["files/1", "files/2"]),
            ("gokapi", "var/lib/gokapi", &["config/config.json", "data/gokapi.sqlite", "data/gokapi.sqlite-wal", "data/custom.sqlite", "data/custom.sqlite-shm", "data/files.db-journal"], &["data/0123abcd", "data/e2e-blob", "data/chunk-1b2c"]),
            ("code-server", "var/lib/code-server", &["data/User/settings.json", "data/User/snippets/rust.json", "data/Machine/settings.json", ".config/code-server/state", "extensions/extensions.json", "extensions/.obsolete"], &["workspace/repo/src/main.rs", "miniconda3/bin/python", "repo/README.md", "extensions/ext-1.0/package.json", ".cache/pip/wheel", ".local/share/x", ".config/gcloud/creds", "data/CachedData/abc/blob", "data/logs/20261217/main.log", "data/User/globalStorage/ext/server.bin", "data/User/workspaceStorage/abc/state.vscdb", "data/User/History/abc/entries.json", ".rustup/toolchains/stable/bin/rustc"]),
            ("stirling-pdf", "var/lib/stirling-pdf", &["configs/custom_settings.yml", "configs/stirling-pdf-DB-2.3.232.mv.db", "pipeline/defaultWebUIConfigs/a.json"], &["storage/u1/file.pdf", "tmp/upload.part", "pipeline/watchedFolders/in.pdf", "pipeline/finishedFolders/out.pdf", "logs/stirling-pdf.log"]),
            ("kapowarr", "var/lib/kapowarr", &["Kapowarr.db", "logs/Kapowarr.log"], &["temp_downloads/issue.cbz"]),
            ("homebox", "var/lib/homebox", &["homebox.db", "homebox.db-wal"], &["data/attachments/receipt.pdf"]),
            ("readeck", "var/lib/readeck", &["db.sqlite3", "db.sqlite3-wal"], &["bookmarks/a1/b2c3.zip"]),
            ("dagu", "var/lib/dagu", &["data/users/u1.json", "data/apikeys/k.json", "dags/etl.yaml"], &["logs/etl/run.log", "data/dag-runs/etl/run.json", "data/artifacts/a.bin", "initial-admin.password"]),
            ("dagu", "etc/dagu", &["config.yaml"], &[".initial-admin.password"]),
            ("stirling-pdf", "etc/stirling-pdf", &["stirling-pdf.env"], &["initial-admin-credentials.txt"]),
            ("changedetection", "var/lib/changedetection", &["changedetection.json", "secret.txt", "url-watches.json", "0b6a5f3e-1c2d-4e5f-8a9b-0c1d2e3f4a5b/watch.json", "0b6a5f3e-1c2d-4e5f-8a9b-0c1d2e3f4a5b/history.txt", "0b6a5f3e-1c2d-4e5f-8a9b-0c1d2e3f4a5b/tag.json", "not-a-uuid/keep.txt"], &["0b6a5f3e-1c2d-4e5f-8a9b-0c1d2e3f4a5b/1700000000.txt.br", "0b6a5f3e-1c2d-4e5f-8a9b-0c1d2e3f4a5b/last-screenshot.png", "0b6a5f3e-1c2d-4e5f-8a9b-0c1d2e3f4a5b/sub/x.bin"]),
            ("tuwunel", "var/lib/tuwunel", &["CURRENT", "MANIFEST-000005"], &["media/abc123"]),
            ("pufferpanel", "var/lib/pufferpanel", &["database.db", "sftp.key", "config/settings.json"], &["servers/abc/world/level.dat", "backups/abc/1.tar.gz", "cache/x.jar", "binaries/java/bin/java"]),
            ("kiwix", "var/lib/kiwix", &["library.xml"], &["zim/wikipedia_en_all.zim"]),
            ("stash", "var/lib/stash", &["config.yml", "stash-go.sqlite", "stash-go.sqlite-wal", "plugins/p/p.yml", "scrapers/s.yml"], &["generated/screenshots/a.jpg", "cache/x", "blobs/ab/cd/ef"]),
            ("trilium", "var/lib/trilium", &["document.db", "document.db-wal", "session_secret.txt"], &["backup/backup-daily.db", "log/trilium-2026-12-20.log"]),
            ("mylar3", "var/lib/mylar3", &["mylar.db", ".ComicTagger/settings"], &["cache/covers/1.jpg", "logs/mylar.log"]),
            ("mediamtx", "var/lib/mediamtx", &["state.json"], &["recordings/cam/2026-12-17_10-00-00.mp4"]),
            ("bookstack", "var/lib/bookstack", &[".env", "themes/custom/functions.php"], &["storage-uploads/files/a.pdf", "public-uploads/images/a.png", "backups/pre-update-database.sql"]),
            ("bookstack", "var/www/bookstack", &[".env", "themes/custom/functions.php"], &["storage/uploads/files/a.pdf", "public/uploads/images/a.png"]),
        ] {
            let (root, env) = fixture();
            let live = env.fs_root.as_ref().unwrap().join(logical);
            for path in kept.iter().chain(excluded) {
                let path = live.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "original").unwrap();
            }
            let mut snapshot = PackageRuntimeSnapshot::capture_blocking(package.into(), Vec::new(), env)
                .await.unwrap();
            assert_ne!(*SNAPSHOT_CAPTURE_THREAD.lock().unwrap(), Some(std::thread::current().id()));
            let backup = snapshot.entries.iter().find_map(|entry| match entry {
                RuntimeSnapshotEntry::Directory { target_path, backup_path, .. } if *target_path == live => Some(backup_path),
                _ => None,
            }).unwrap();
            for path in kept {
                assert!(backup.join(path).is_file(), "{package}: {path}");
            }
            for path in excluded {
                assert!(!backup.join(path).exists(), "{package}: {path}");
            }
            for path in kept.iter().chain(excluded) {
                std::fs::write(live.join(path), "changed").unwrap();
            }
            tokio::task::spawn_blocking(move || snapshot.restore()).await.unwrap().unwrap();
            for path in kept {
                assert_eq!(std::fs::read_to_string(live.join(path)).unwrap(), "original");
            }
            for path in excluded {
                assert_eq!(std::fs::read_to_string(live.join(path)).unwrap(), "changed");
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn retained_exclusions_mirror_missing_parent_modes() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("af-retain-parents-{}", uuid::Uuid::new_v4()));
        let old = root.join("old");
        let target = root.join("target");
        std::fs::create_dir_all(old.join("data/User/globalStorage")).unwrap();
        std::fs::write(old.join("data/User/globalStorage/state"), "live").unwrap();
        // A read-only live parent must still receive the retained payload (mode applied last).
        std::fs::set_permissions(old.join("data"), std::fs::Permissions::from_mode(0o555)).unwrap();
        std::fs::set_permissions(
            old.join("data/User"),
            std::fs::Permissions::from_mode(0o750),
        )
        .unwrap();
        std::fs::create_dir_all(&target).unwrap();
        let mut swap = CommittedSwap {
            target_path: target.clone(),
            old_path: Some(old.clone()),
            retained: Vec::new(),
        };
        swap.retain_exclusions(RuntimeFilter::CodeServer).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(&target.join("data")), 0o555);
        assert_eq!(mode(&target.join("data/User")), 0o750);
        assert_eq!(
            std::fs::read_to_string(target.join("data/User/globalStorage/state")).unwrap(),
            "live"
        );
        assert_eq!(
            swap.retained,
            vec![PathBuf::from("data/User/globalStorage")]
        );
        for dir in [old.join("data"), target.join("data")] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cumulative_preflight_rejects_before_copy() {
        let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
        let (root, env) = fixture();
        let live = env.fs_root.as_ref().unwrap().join("var/lib/sonarr");
        std::fs::create_dir_all(&live).unwrap();
        for name in ["first.db", "second.db"] {
            // Each sparse file is below the default ceiling, but together they exceed it.
            std::fs::File::create(live.join(name))
                .unwrap()
                .set_len(1100 * 1024 * 1024)
                .unwrap();
        }
        let error = PackageRuntimeSnapshot::capture("sonarr", &[], &env, false)
            .err()
            .unwrap();
        assert!(error.contains("2147483648-byte copy ceiling"), "{error}");
        assert!(error.contains("var/lib/sonarr/"), "{error}");
        let recovery_root = env.recovery_root.as_ref().unwrap();
        assert_eq!(std::fs::read_dir(recovery_root).unwrap().count(), 0);
        assert!(
            !env.temp_dir.exists(),
            "runtime snapshot capture must not write into disposable temp_dir"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn jellyfin_preflight_ignores_large_regenerable_and_backup_dirs() {
        let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
        let (root, env) = fixture();
        let live = env.fs_root.as_ref().unwrap().join("var/lib/jellyfin");

        // Essential state kept in snapshot (including a regular file whose name matches an
        // excluded directory name so we verify only directories are pruned).
        let kept_files = [
            "data/jellyfin.db",
            "data/subtitles-config.xml",
            "plugins/Plugin.dll",
            "root/default/Movies/options.xml",
            "backups",
        ];
        for rel in kept_files {
            let p = live.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "original").unwrap();
        }

        // Large sparse payloads exceeding the 2 GiB ceiling individually in regenerable/backup dirs.
        let excluded_large = [
            "data/trickplay/ab/320-10/0.bif",
            "data/subtitles/cd/track.sup",
            "data/attachments/ef/font.ttf",
            "data/keyframes/gh/index.json",
            "data/backups/jellyfin-full.zip",
            "data/SQLiteBackups/jellyfin.db.pre-resync.bak",
            "data/transcoding-temp/segment.ts",
            ".cache/mesa_shader_cache/shader.bin",
            "metadata/library/poster.jpg",
        ];
        let mut original_inodes = Vec::new();
        for rel in excluded_large {
            let p = live.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::File::create(&p)
                .unwrap()
                .set_len(2500 * 1024 * 1024)
                .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                original_inodes.push((rel, std::fs::symlink_metadata(&p).unwrap().ino()));
            }
        }

        let mut snapshot = PackageRuntimeSnapshot::capture("jellyfin", &[], &env, false)
            .expect("capture succeeds");
        let backup = snapshot
            .entries
            .iter()
            .find_map(|entry| match entry {
                RuntimeSnapshotEntry::Directory {
                    target_path,
                    backup_path,
                    ..
                } if *target_path == live => Some(backup_path.clone()),
                _ => None,
            })
            .unwrap();

        for rel in kept_files {
            assert!(backup.join(rel).is_file(), "expected kept file {rel}");
        }
        for rel in excluded_large {
            assert!(
                !backup.join(rel).exists(),
                "excluded payload {rel} must not be copied into backup"
            );
        }

        for rel in kept_files {
            std::fs::write(live.join(rel), "mutated").unwrap();
        }
        snapshot.restore().expect("restore succeeds");

        for rel in kept_files {
            assert_eq!(std::fs::read_to_string(live.join(rel)).unwrap(), "original");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            for (rel, orig_ino) in original_inodes {
                let restored_meta = std::fs::symlink_metadata(live.join(rel)).unwrap();
                assert_eq!(
                    restored_meta.ino(),
                    orig_ino,
                    "excluded payload {rel} must be retained in place via rename"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dispatcharr_preflight_ignores_venv_node_modules_and_regenerable_data_dirs() {
        let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
        let (root, env) = fixture();
        let live_opt = env.fs_root.as_ref().unwrap().join("opt/dispatcharr");
        let live_data = env.fs_root.as_ref().unwrap().join("var/lib/dispatcharr");

        let kept_opt = [
            "version.py",
            ".af-version",
            "aetherflow_asgi.py",
            "frontend/dist/index.html",
            "static/assets/app.js",
        ];
        for rel in kept_opt {
            let p = live_opt.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "original-opt").unwrap();
        }
        let excluded_opt = [
            "env/lib/python3.13/site-packages/torch/libtorch.so",
            "frontend/node_modules/react/index.js",
        ];
        let mut opt_inodes = Vec::new();
        for rel in excluded_opt {
            let p = live_opt.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::File::create(&p)
                .unwrap()
                .set_len(2500 * 1024 * 1024)
                .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                opt_inodes.push((rel, std::fs::symlink_metadata(&p).unwrap().ino()));
            }
        }

        let kept_data = [
            ".aetherflow-data-owner",
            "plugins/custom/plugin.py",
            "logos/channel.png",
            "uploads/m3us/local.m3u",
            "media/custom.txt",
        ];
        for rel in kept_data {
            let p = live_data.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "original-data").unwrap();
        }
        let excluded_data = [
            "media/cached_epg/2.xml",
            "media/cached_m3u/1.m3u",
            "cache/celerybeat-schedule",
            "logo_cache/1.png",
            "logs/dispatcharr.log",
            "backups/dispatcharr-backup.zip",
            "recordings/show.ts",
        ];
        let mut data_inodes = Vec::new();
        for rel in excluded_data {
            let p = live_data.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::File::create(&p)
                .unwrap()
                .set_len(2500 * 1024 * 1024)
                .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                data_inodes.push((rel, std::fs::symlink_metadata(&p).unwrap().ino()));
            }
        }

        let mut snapshot = PackageRuntimeSnapshot::capture("dispatcharr", &[], &env, false)
            .expect("dispatcharr capture succeeds despite >2 GiB venv/node_modules/cache");
        let backup_for = |target: &Path| {
            snapshot
                .entries
                .iter()
                .find_map(|entry| match entry {
                    RuntimeSnapshotEntry::Directory {
                        target_path,
                        backup_path,
                        ..
                    } if target_path == target => Some(backup_path.clone()),
                    _ => None,
                })
                .unwrap()
        };
        let opt_backup = backup_for(&live_opt);
        let data_backup = backup_for(&live_data);

        for rel in kept_opt {
            if is_receipt_file_name(rel) {
                assert!(
                    snapshot
                        .embedded_receipts
                        .iter()
                        .any(|r| r.path == live_opt.join(rel)),
                    "expected embedded receipt {rel}"
                );
            } else {
                assert!(opt_backup.join(rel).is_file(), "expected kept opt {rel}");
            }
        }
        for rel in excluded_opt {
            assert!(
                !opt_backup.join(rel).exists(),
                "excluded opt payload {rel} must not be copied into backup"
            );
        }
        for rel in kept_data {
            assert!(data_backup.join(rel).is_file(), "expected kept data {rel}");
        }
        for rel in excluded_data {
            assert!(
                !data_backup.join(rel).exists(),
                "excluded data payload {rel} must not be copied into backup"
            );
        }

        for rel in kept_opt {
            std::fs::write(live_opt.join(rel), "mutated-opt").unwrap();
        }
        for rel in kept_data {
            std::fs::write(live_data.join(rel), "mutated-data").unwrap();
        }
        snapshot.restore().expect("dispatcharr restore succeeds");

        for rel in kept_opt {
            assert_eq!(
                std::fs::read_to_string(live_opt.join(rel)).unwrap(),
                "original-opt"
            );
        }
        for rel in kept_data {
            assert_eq!(
                std::fs::read_to_string(live_data.join(rel)).unwrap(),
                "original-data"
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            for (rel, orig_ino) in opt_inodes {
                assert_eq!(
                    std::fs::symlink_metadata(live_opt.join(rel)).unwrap().ino(),
                    orig_ino,
                    "excluded opt payload {rel} must be retained in place via rename"
                );
            }
            for (rel, orig_ino) in data_inodes {
                assert_eq!(
                    std::fs::symlink_metadata(live_data.join(rel))
                        .unwrap()
                        .ino(),
                    orig_ino,
                    "excluded data payload {rel} must be retained in place via rename"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn test_state_restore_runtime_filter_parity_table_matches_shell() {
        #[derive(serde::Deserialize)]
        struct ParityCase {
            filter: String,
            rel: Option<String>,
            rel_hex: Option<String>,
            is_dir: bool,
            excluded: bool,
        }

        let table_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/snapshot_filter_parity.json");
        let raw = std::fs::read_to_string(&table_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", table_path.display()));
        let cases: Vec<ParityCase> = serde_json::from_str(&raw).expect("valid parity table JSON");
        assert!(cases.len() >= 50, "parity table must cover all six filters");

        for case in &cases {
            let filter = match case.filter.as_str() {
                "plex" => RuntimeFilter::Plex,
                "media-server" => RuntimeFilter::MediaServer,
                "silo" => RuntimeFilter::Silo,
                "nextcloud" => RuntimeFilter::Nextcloud,
                "paperless" => RuntimeFilter::Paperless,
                "calibre" => RuntimeFilter::Calibre,
                "dispatcharr" => RuntimeFilter::BulkPayload(DISPATCHARR_DATA_EXCLUDES),
                other => panic!("unexpected filter {other:?} in parity table"),
            };
            let rel_buf: PathBuf = if let Some(ref rel) = case.rel {
                PathBuf::from(rel)
            } else if let Some(ref hex) = case.rel_hex {
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStringExt;
                    assert_eq!(hex.len() % 2, 0, "odd-length rel_hex: {hex}");
                    let bytes: Vec<u8> = (0..hex.len())
                        .step_by(2)
                        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("valid hex"))
                        .collect();
                    PathBuf::from(std::ffi::OsString::from_vec(bytes))
                }
                #[cfg(not(unix))]
                {
                    let _ = hex;
                    continue;
                }
            } else {
                panic!("parity case must specify rel or rel_hex");
            };
            let actual = filter.excludes(&rel_buf, case.is_dir);
            assert_eq!(
                actual, case.excluded,
                "parity mismatch for filter={} rel={:?} is_dir={}",
                case.filter, rel_buf, case.is_dir
            );
        }
    }

    #[test]
    fn test_state_restore_media_server_preflight_charges_regular_file_with_excluded_name() {
        let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
        let root = PathBuf::from("/var/tmp").join(format!(
            "af-state-restore-media-regfile-{}",
            uuid::Uuid::new_v4()
        ));
        let env = crate::PackageExecutionEnv {
            fs_root: Some(root.join("host")),
            temp_dir: root.join("staging"),
            recovery_root: Some(root.join("recovery")),
            ..Default::default()
        };
        let live = env.fs_root.as_ref().unwrap().join("var/lib/jellyfin");
        std::fs::create_dir_all(&live).unwrap();
        // Sparse 3 GiB regular file named "metadata": only directories are excluded by MediaServer.
        std::fs::File::create(live.join("metadata"))
            .unwrap()
            .set_len(3 * 1024 * 1024 * 1024)
            .unwrap();

        let err = PackageRuntimeSnapshot::capture("jellyfin", &[], &env, false)
            .expect_err("3 GiB regular file named metadata must trigger the copy ceiling");
        assert!(err.contains("2147483648-byte copy ceiling"), "{err}");
        assert!(err.contains("metadata"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn test_state_restore_planted_symlinks_match_filter_policy_without_following() {
        use std::os::unix::fs::{symlink, MetadataExt};

        let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
        let root = PathBuf::from("/var/tmp").join(format!(
            "af-state-restore-planted-symlinks-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let outside_secret = outside.join("secret.txt");
        std::fs::write(&outside_secret, "DO_NOT_READ_OR_TOUCH").unwrap();
        let outside_ino = std::fs::symlink_metadata(&outside_secret).unwrap().ino();

        // Each tuple: (package, logical_dir, kept_file, symlinks: &[(rel, excluded)])
        type PlantedCase<'a> = (&'a str, &'a str, &'a str, &'a [(&'a str, bool)]);
        let cases: &[PlantedCase<'_>] = &[
            (
                "jellyfin",
                "var/lib/jellyfin",
                "config/system.xml",
                &[("data", false), ("cache", false)],
            ),
            (
                "silo",
                "var/lib/silo",
                "config/app.conf",
                &[("data", false), ("cache", true)],
            ),
            (
                "nextcloud",
                "var/www/nextcloud",
                "config/config.php",
                &[("data", true), ("cache", false)],
            ),
            (
                "paperless-ngx",
                "var/lib/paperless",
                "config/paperless.conf",
                &[("data", false), ("cache", false), ("media", true)],
            ),
            (
                "plex",
                "var/lib/plexmediaserver",
                "Library/Application Support/Plex Media Server/Preferences.xml",
                &[
                    ("data", false),
                    ("cache", false),
                    ("Library/Application Support/Plex Media Server/Cache", true),
                ],
            ),
            (
                "calibreweb",
                "var/lib/calibre-library",
                "metadata.db",
                &[("data", true), ("cache", true), ("extra.db", false)],
            ),
            (
                "dispatcharr",
                "var/lib/dispatcharr",
                "plugins/custom/plugin.py",
                &[
                    ("media/cached_epg", true),
                    ("cache", true),
                    ("logos/ext", false),
                ],
            ),
        ];

        for &(package, logical, kept_rel, symlinks) in cases {
            let case_root = root.join(package);
            let env = crate::PackageExecutionEnv {
                fs_root: Some(case_root.join("host")),
                temp_dir: case_root.join("staging"),
                recovery_root: Some(case_root.join("recovery")),
                ..Default::default()
            };
            let live = env.fs_root.as_ref().unwrap().join(logical);
            let kept_path = live.join(kept_rel);
            std::fs::create_dir_all(kept_path.parent().unwrap()).unwrap();
            std::fs::write(&kept_path, "original").unwrap();

            let mut orig_link_inos = Vec::new();
            for &(link_rel, excluded) in symlinks {
                let lp = live.join(link_rel);
                std::fs::create_dir_all(lp.parent().unwrap()).unwrap();
                symlink(&outside, &lp).unwrap();
                orig_link_inos.push((
                    link_rel,
                    excluded,
                    std::fs::symlink_metadata(&lp).unwrap().ino(),
                ));
            }

            let mut snapshot = PackageRuntimeSnapshot::capture(package, &[], &env, false)
                .unwrap_or_else(|e| panic!("{package} capture failed: {e}"));
            let backup = snapshot
                .entries
                .iter()
                .find_map(|entry| match entry {
                    RuntimeSnapshotEntry::Directory {
                        target_path,
                        backup_path,
                        ..
                    } if *target_path == live => Some(backup_path.clone()),
                    _ => None,
                })
                .expect("directory backup entry");

            for &(link_rel, excluded, _) in &orig_link_inos {
                let bp = backup.join(link_rel);
                if excluded {
                    assert!(
                        std::fs::symlink_metadata(&bp).is_err(),
                        "{package}: excluded symlink {link_rel} must not be copied into backup"
                    );
                } else {
                    let bmeta = std::fs::symlink_metadata(&bp).unwrap_or_else(|e| {
                        panic!("{package}: non-excluded symlink {link_rel} missing in backup: {e}")
                    });
                    assert!(
                        bmeta.file_type().is_symlink(),
                        "{package}: non-excluded symlink {link_rel} must stay a symlink in backup (never followed)"
                    );
                    assert_eq!(std::fs::read_link(&bp).unwrap(), outside);
                }
            }

            std::fs::write(&kept_path, "mutated").unwrap();
            snapshot
                .restore()
                .unwrap_or_else(|e| panic!("{package} restore failed: {e}"));
            assert_eq!(std::fs::read_to_string(&kept_path).unwrap(), "original");

            for &(link_rel, excluded, orig_ino) in &orig_link_inos {
                let lp = live.join(link_rel);
                let lmeta = std::fs::symlink_metadata(&lp).unwrap();
                assert!(
                    lmeta.file_type().is_symlink(),
                    "{package}: {link_rel} must remain a symlink"
                );
                assert_eq!(std::fs::read_link(&lp).unwrap(), outside);
                if excluded {
                    assert_eq!(
                        lmeta.ino(),
                        orig_ino,
                        "{package}: excluded symlink {link_rel} must be retained in place by rename"
                    );
                }
            }

            assert_eq!(
                std::fs::read_to_string(&outside_secret).unwrap(),
                "DO_NOT_READ_OR_TOUCH"
            );
            assert_eq!(
                std::fs::symlink_metadata(&outside_secret).unwrap().ino(),
                outside_ino
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn test_state_restore_deep_excluded_dir_4200_levels_never_blocks_capture_or_restore() {
        use std::ffi::CString;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::fs::MetadataExt;

        const EXCLUDED_DEPTH: usize = 4200;
        const { assert!(EXCLUDED_DEPTH <= 5000) };

        let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
        let root = PathBuf::from("/var/tmp").join(format!(
            "af-state-restore-deep-excluded-{}",
            uuid::Uuid::new_v4()
        ));
        let env = crate::PackageExecutionEnv {
            fs_root: Some(root.join("host")),
            temp_dir: root.join("staging"),
            recovery_root: Some(root.join("recovery")),
            ..Default::default()
        };
        let live = env.fs_root.as_ref().unwrap().join("var/lib/jellyfin");
        std::fs::create_dir_all(live.join("data")).unwrap();
        std::fs::write(live.join("data/jellyfin.db"), "original-db").unwrap();
        let cache_dir = live.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let cache_ino = std::fs::symlink_metadata(&cache_dir).unwrap().ino();

        // Build 4200 nested `d` levels fd-relative under `cache/`.
        let c_cache = CString::new(cache_dir.to_string_lossy().as_bytes()).unwrap();
        let raw = unsafe {
            libc::open(
                c_cache.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        assert!(raw >= 0);
        let mut cur = unsafe { OwnedFd::from_raw_fd(raw) };
        let c_d = CString::new("d").unwrap();
        for _ in 0..EXCLUDED_DEPTH {
            assert_eq!(
                unsafe { libc::mkdirat(cur.as_raw_fd(), c_d.as_ptr(), 0o755) },
                0
            );
            let next_raw = unsafe {
                libc::openat(
                    cur.as_raw_fd(),
                    c_d.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            assert!(next_raw >= 0);
            cur = unsafe { OwnedFd::from_raw_fd(next_raw) };
        }
        drop(cur);

        let mut snapshot = PackageRuntimeSnapshot::capture("jellyfin", &[], &env, false)
            .expect("4200-level excluded cache/ must not block capture");
        let backup = snapshot
            .entries
            .iter()
            .find_map(|entry| match entry {
                RuntimeSnapshotEntry::Directory {
                    target_path,
                    backup_path,
                    ..
                } if *target_path == live => Some(backup_path.clone()),
                _ => None,
            })
            .unwrap();
        assert!(!backup.join("cache").exists());

        std::fs::write(live.join("data/jellyfin.db"), "mutated-db").unwrap();
        snapshot
            .restore()
            .expect("4200-level excluded cache/ must not block restore");

        assert_eq!(
            std::fs::read_to_string(live.join("data/jellyfin.db")).unwrap(),
            "original-db"
        );
        assert_eq!(
            std::fs::symlink_metadata(&cache_dir).unwrap().ino(),
            cache_ino,
            "excluded 4200-level cache/ must be retained by rename"
        );

        let status = std::process::Command::new("rm")
            .args(["-rf", "--one-file-system", "--"])
            .arg(&root)
            .status()
            .expect("rm -rf cleanup");
        assert!(status.success());
    }

    #[test]
    fn test_state_restore_copy_ceiling_clips_long_offending_path() {
        let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
        let root = PathBuf::from("/var/tmp").join(format!(
            "af-state-restore-ceiling-clip-{}",
            uuid::Uuid::new_v4()
        ));
        let env = crate::PackageExecutionEnv {
            fs_root: Some(root.join("host")),
            temp_dir: root.join("staging"),
            recovery_root: Some(root.join("recovery")),
            ..Default::default()
        };
        let mut dir = env.fs_root.as_ref().unwrap().join("var/lib/sonarr");
        for i in 0..15 {
            dir = dir.join(format!("segment_{i:02}_xxxxxxxxxxxxxxxxxxxx"));
        }
        std::fs::create_dir_all(&dir).unwrap();
        let huge = dir.join("giant.db");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(2200 * 1024 * 1024)
            .unwrap();

        let err = PackageRuntimeSnapshot::capture("sonarr", &[], &env, false)
            .expect_err("must exceed copy ceiling");
        assert!(err.contains("2147483648-byte copy ceiling"), "{err}");
        assert!(
            err.contains("…"),
            "long offending path must be clipped: {err}"
        );
        assert!(
            err.contains("giant.db"),
            "clipped path must keep filename: {err}"
        );
        assert!(err.len() < 320, "clipped error should stay concise: {err}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
