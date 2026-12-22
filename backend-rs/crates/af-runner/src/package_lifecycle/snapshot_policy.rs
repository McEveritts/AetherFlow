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

    pub(super) fn excludes(self, relative: &Path, meta: &std::fs::Metadata) -> bool {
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
                meta.is_dir()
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
                    && (name == "data" || name.starts_with("updater-"))
            }
            Self::Paperless => {
                relative == Path::new("media") || relative == Path::new("data/index")
            }
            Self::Calibre => {
                !meta.is_dir()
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
                    || (meta.is_dir()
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
                        && !meta.is_dir()
                        && matches!(name, "watch.json" | "tag.json" | "history.txt"))
            }
            // Shared upload blobs (40-hex SHA1 names, chunk-<uuid>) sit beside the
            // SQLite database in data/; keep any SQLite DB and its journals.
            Self::Gokapi => {
                !meta.is_dir()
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

    fn scan(
        path: &Path,
        target: &Path,
        filter: RuntimeFilter,
        bytes: &mut u64,
        limit: u64,
    ) -> Result<(), String> {
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("Failed to stat {}: {e}", path.display()))?;
        if path != target
            && filter.excludes(
                path.strip_prefix(target).expect("child is beneath target"),
                &meta,
            )
        {
            return Ok(());
        }
        if meta.is_dir() {
            for entry in std::fs::read_dir(path)
                .map_err(|e| format!("Failed to read dir {}: {e}", path.display()))?
            {
                let entry = entry
                    .map_err(|e| format!("Failed to read entry in {}: {e}", path.display()))?;
                if !entry.file_name().to_string_lossy().contains(".af-backup.") {
                    scan(&entry.path(), target, filter, bytes, limit)?;
                }
            }
        } else if meta.is_file() {
            // Charge logical size, counting sparse and reflinkable files conservatively.
            *bytes = bytes.saturating_add(meta.len());
            if *bytes > limit {
                return Err(format!(
                    "Runtime snapshot exceeds the {limit}-byte copy ceiling (at least {bytes} bytes at {})",
                    path.display()
                ));
            }
        }
        Ok(())
    }

    let mut bytes = 0_u64;
    for (target, _) in targets {
        verify_no_symlink_ancestors_with_root(target, root)?;
        if !matches!(std::fs::symlink_metadata(target), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
        {
            scan(
                target,
                target,
                RuntimeFilter::for_target(package, target, root),
                &mut bytes,
                limit,
            )?;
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

/// Applies the live owner/mode to parents created by `retain_exclusions`, deepest first, through a
/// directory fd opened with O_NOFOLLOW so a swapped-in symlink is never followed.
fn apply_created_parent_metadata(created: &[(PathBuf, std::fs::Metadata)]) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    // SAFETY: geteuid has no preconditions.
    let is_root = unsafe { libc::geteuid() } == 0;
    for (dir, source_meta) in created.iter().rev() {
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(dir)?;
        if is_root {
            std::os::unix::fs::fchown(&handle, Some(source_meta.uid()), Some(source_meta.gid()))?;
        }
        handle.set_permissions(std::fs::Permissions::from_mode(source_meta.mode() & 0o7777))?;
    }
    Ok(())
}

impl CommittedSwap {
    pub(super) fn retain_exclusions(&mut self, filter: RuntimeFilter) -> std::io::Result<()> {
        fn walk(
            old: &Path,
            swap: &mut CommittedSwap,
            relative: &Path,
            filter: RuntimeFilter,
            created_parents: &mut Vec<(PathBuf, std::fs::Metadata)>,
        ) -> std::io::Result<()> {
            for entry in std::fs::read_dir(old.join(relative))? {
                let entry = entry?;
                let child = relative.join(entry.file_name());
                let meta = std::fs::symlink_metadata(entry.path())?;
                if filter.excludes(&child, &meta) {
                    let destination = swap.target_path.join(&child);
                    verify_no_symlink_ancestors_with_root(&destination, None)
                        .map_err(std::io::Error::other)?;
                    // Parents missing from the restored snapshot (e.g. created by the app after
                    // the snapshot) are created private and writable here; their live owner/mode
                    // is applied deepest-first after the walk, so read-only parents still accept
                    // the retained payloads and the service user can write where it could before.
                    let mut parent_relative = PathBuf::new();
                    for component in relative.components() {
                        parent_relative.push(component);
                        let target_dir = swap.target_path.join(&parent_relative);
                        match target_dir.symlink_metadata() {
                            Ok(meta) if meta.is_dir() => continue,
                            Ok(_) => {
                                return Err(std::io::Error::other(format!(
                                    "Restored snapshot has a non-directory at {}",
                                    target_dir.display()
                                )));
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                            Err(error) => return Err(error),
                        }
                        {
                            use std::os::unix::fs::DirBuilderExt;
                            std::fs::DirBuilder::new().mode(0o700).create(&target_dir)?;
                        }
                        let source_meta = std::fs::symlink_metadata(old.join(&parent_relative))?;
                        created_parents.push((target_dir, source_meta));
                    }
                    if destination.symlink_metadata().is_ok() {
                        return Err(std::io::Error::other(format!(
                            "Conflicting snapshot payload at {}",
                            destination.display()
                        )));
                    }
                    std::fs::rename(entry.path(), destination)?;
                    swap.retained.push(child);
                } else if meta.is_dir() {
                    walk(old, swap, &child, filter, created_parents)?;
                }
            }
            Ok(())
        }

        if filter != RuntimeFilter::None {
            if let Some(old) = self
                .old_path
                .clone()
                .filter(|path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir()))
            {
                let mut created_parents = Vec::new();
                walk(&old, self, Path::new(""), filter, &mut created_parents)?;
                apply_created_parent_metadata(&created_parents)?;
            }
        }
        Ok(())
    }

    pub(super) fn revert(self) -> std::io::Result<()> {
        if let Some(old) = &self.old_path {
            for path in &self.retained {
                std::fs::rename(self.target_path.join(path), old.join(path))?;
            }
        }
        if self.target_path.symlink_metadata()?.is_dir() {
            std::fs::remove_dir_all(&self.target_path)?;
        } else {
            std::fs::remove_file(&self.target_path)?;
        }
        if let Some(old) = self.old_path {
            std::fs::rename(old, self.target_path)?;
        }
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
}
