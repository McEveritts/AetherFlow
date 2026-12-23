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
}
