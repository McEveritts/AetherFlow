//! High-level backup bundle creation, listing, retention pruning, and system maintenance
//! ownership registry for `af-host`.
//!
//! Bridges `packages/system/af-backup` (multi-target host configuration archive + chunking)
//! with `af-api` / `af-services` (online SQLite `VACUUM INTO` snapshot + `.sha256` sidecar),
//! producing a unified, manifest-backed backup bundle without ever plain-copying a live SQLite DB.

use crate::error::{HostBackupError, HostBackupResult};
use crate::manifest::{BackupManifest, BackupManifestEntry, BackupTargetKind};
use crate::restore::verify_tar_gz_against_manifest_with_trusted_uid;
use crate::snapshot::{
    snapshot_sqlite_database, verify_sqlite_snapshot_integrity_with_trusted_uid, SnapshotOptions,
    SqliteSnapshotReceipt,
};
use crate::verify::{
    checksum_sidecar_path, create_unique_private_staging_dir, create_unique_private_temp_file,
    ensure_private_dir_all, open_existing_regular_file_nofollow, open_or_create_dir_nofollow,
    parse_exact_chunk_index, reject_if_symlink, reject_symlink_chain, safe_backup_file_path,
    split_backup_into_chunks, sync_parent_directory, validate_backup_filename,
    validate_no_parent_traversal, validate_relative_backup_path,
    verify_file_with_sidecar_and_trusted_uid, write_sha256_sidecar,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tar::Builder;

/// Default retention limit matching `af-api::storage::MAX_RETAINED_BACKUPS` (`10`).
pub const DEFAULT_MAX_RETAINED_BACKUPS: usize = 10;

/// Default retention age in days matching `af-api::storage::RETENTION_DAYS` (`7`).
pub const DEFAULT_RETENTION_DAYS: i64 = 7;

/// Source target specification for host configuration files/directories included in a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBackupTargetSpec {
    /// Relative path inside the backup archive/manifest (e.g., `"etc/aetherflow/aetherflow.env"`).
    pub archive_relative_path: String,
    /// Actual source path on the host filesystem (or isolated test root).
    pub source_path: PathBuf,
    /// Optional logical FHS path recorded in the manifest for operator reference.
    pub logical_fhs_path: Option<String>,
    /// Whether missing source path should fail the backup (`false` matches `af-backup`'s `get_valid_targets`).
    pub required: bool,
}

/// Configuration for creating a host backup bundle (SQLite snapshot + optional config tar.gz + manifest).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBackupConfig {
    /// Directory where backup artifacts, `.sha256` sidecars, and `.manifest.json` files are stored.
    pub backup_dir: PathBuf,
    /// Current AetherFlow application version recorded in the manifest (e.g., `"v4.0.0"`).
    pub app_version: String,
    /// Optional live SQLite database path to snapshot consistently via `VACUUM INTO` / Online Backup API.
    pub sqlite_db_path: Option<PathBuf>,
    /// Snapshot capture options for SQLite.
    pub snapshot_options: SnapshotOptions,
    /// Optional host configuration targets (matching `packages/system/af-backup` `TARGETS`).
    pub config_targets: Vec<HostBackupTargetSpec>,
    /// Optional chunk split size in bytes (matching `af-backup create [chunk-size]`).
    pub chunk_size_bytes: Option<u64>,
    /// Maximum number of backups retained during pruning (`10`).
    pub max_retained_backups: usize,
    /// Minimum age in days before backups beyond `max_retained_backups` are pruned (`7`).
    pub retention_days: i64,
}

impl HostBackupConfig {
    /// Creates an isolated backup configuration rooted under `root` (ideal for unit tests and staging).
    pub fn for_isolated_root(root: &Path, app_version: impl Into<String>) -> Self {
        let owner_home = root.join("home/aetherflow");
        Self {
            backup_dir: root.join("var/lib/aetherflow/backups"),
            app_version: app_version.into(),
            sqlite_db_path: Some(root.join("var/lib/aetherflow/aetherflow.sqlite")),
            snapshot_options: SnapshotOptions::default(),
            config_targets: default_host_targets_for_root(root, &owner_home),
            chunk_size_bytes: None,
            max_retained_backups: DEFAULT_MAX_RETAINED_BACKUPS,
            retention_days: DEFAULT_RETENTION_DAYS,
        }
    }
}

impl Default for HostBackupConfig {
    fn default() -> Self {
        let owner_home = std::env::var("HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/home/aetherflow"));
        Self {
            backup_dir: PathBuf::from("/var/lib/aetherflow/backups"),
            app_version: crate::default_host_app_version(),
            sqlite_db_path: Some(PathBuf::from("/var/lib/aetherflow/aetherflow.sqlite")),
            snapshot_options: SnapshotOptions::default(),
            config_targets: default_host_targets_for_root(Path::new("/"), &owner_home),
            chunk_size_bytes: None,
            max_retained_backups: DEFAULT_MAX_RETAINED_BACKUPS,
            retention_days: DEFAULT_RETENTION_DAYS,
        }
    }
}

/// Returns the canonical host configuration targets, prioritizing v4 `/etc/aetherflow`
/// while retaining optional legacy `/etc/AetherFlow` compatibility, parameterized by `fs_root`
/// and `owner_home` so tests never touch real `/etc` or `/home`.
pub fn default_host_targets_for_root(
    fs_root: &Path,
    owner_home: &Path,
) -> Vec<HostBackupTargetSpec> {
    vec![
        HostBackupTargetSpec {
            archive_relative_path: "etc/aetherflow".to_string(),
            source_path: fs_root.join("etc/aetherflow"),
            logical_fhs_path: Some("/etc/aetherflow".to_string()),
            required: false,
        },
        HostBackupTargetSpec {
            archive_relative_path: "etc/AetherFlow".to_string(),
            source_path: fs_root.join("etc/AetherFlow"),
            logical_fhs_path: Some("/etc/AetherFlow".to_string()),
            required: false,
        },
        HostBackupTargetSpec {
            archive_relative_path: "var/lib/aetherflow/.master.creds".to_string(),
            source_path: fs_root.join("var/lib/aetherflow/.master.creds"),
            logical_fhs_path: Some("/var/lib/aetherflow/.master.creds".to_string()),
            required: false,
        },
        HostBackupTargetSpec {
            archive_relative_path: "var/lib/aetherflow/oidc_rsa.pem".to_string(),
            source_path: fs_root.join("var/lib/aetherflow/oidc_rsa.pem"),
            logical_fhs_path: Some("/var/lib/aetherflow/oidc_rsa.pem".to_string()),
            required: false,
        },
        HostBackupTargetSpec {
            archive_relative_path: "home/owner/.rtorrent.rc".to_string(),
            source_path: owner_home.join(".rtorrent.rc"),
            logical_fhs_path: Some("~/.rtorrent.rc".to_string()),
            required: false,
        },
    ]
}

/// Summary receipt returned when a host backup operation completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBackupReceipt {
    pub backup_id: String,
    pub primary_artifact_path: PathBuf,
    pub primary_sidecar_path: PathBuf,
    pub manifest_path: PathBuf,
    pub manifest_sidecar_path: PathBuf,
    pub sqlite_receipt: Option<SqliteSnapshotReceipt>,
    pub archive_path: Option<PathBuf>,
    pub chunk_paths: Vec<PathBuf>,
    pub manifest: BackupManifest,
}

/// Summary item returned when listing existing backups in `backup_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInventoryItem {
    pub filename: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub modified_at: String,
    pub checksum_present: bool,
    pub checksum_sha256: Option<String>,
    pub manifest_present: bool,
    pub chunk_count: usize,
}

/// The exact generation of a published backup that a caller verified before deleting it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupGeneration {
    /// Device number of the verified primary artifact.
    pub device: u64,
    /// Inode number of the verified primary artifact.
    pub inode: u64,
    /// Lowercase SHA-256 digest of the verified primary artifact.
    pub sha256: String,
}

/// Name rules for a primary backup artifact: a safe basename ending in `.sqlite` or `.tar.gz`
/// that is not a temporary or staging file. Inventory, listing, upload and delete all share
/// this, so a file is either a backup everywhere or nowhere.
pub fn is_backup_primary_name(name: &str) -> bool {
    (name.ends_with(".sqlite") || name.ends_with(".tar.gz"))
        && !name.contains(".staging")
        && !name.contains(".tmp")
        // Rejects leading dots, separators, `..` and surrounding whitespace.
        && validate_backup_filename(name).is_ok_and(|clean| clean == name)
}

/// Creates a consistent SQLite snapshot backup (`aetherflow_<timestamp>.sqlite`), its `.sha256`
/// sidecar, and its versioned `.manifest.json` (+ `.manifest.json.sha256`) inside `config.backup_dir`.
///
/// This is the canonical shared implementation for `af-api::storage::perform_system_backup`
/// and `af-services::workers::execute_online_sqlite_backup`.
pub fn create_sqlite_snapshot_backup(
    config: &HostBackupConfig,
    timestamp_slug: Option<&str>,
) -> HostBackupResult<HostBackupReceipt> {
    ensure_private_dir_all(&config.backup_dir, "backup_dir")?;

    let db_source = config.sqlite_db_path.as_ref().ok_or_else(|| {
        HostBackupError::InvalidConfig(
            "sqlite_db_path is required for create_sqlite_snapshot_backup".to_string(),
        )
    })?;

    let ts = timestamp_slug
        .map(|s| s.to_string())
        .unwrap_or_else(|| Utc::now().format("%Y-%m-%d_%H-%M-%S").to_string());
    let filename = validate_backup_filename(&format!("aetherflow_{}.sqlite", ts))?;
    let snapshot_dest = safe_backup_file_path(&config.backup_dir, &filename)?;

    let sqlite_receipt = snapshot_sqlite_database(
        db_source,
        &snapshot_dest,
        &filename,
        &config.snapshot_options,
    )?;

    let mut manifest = BackupManifest::new(&config.app_version, &filename)?;
    manifest.sqlite_snapshot = Some(sqlite_receipt.metadata.clone());
    manifest.add_file_with_metadata_source_and_trusted_uid(
        &filename,
        &snapshot_dest,
        Some(db_source),
        config.snapshot_options.trusted_source_uid,
        BackupTargetKind::SqliteSnapshot,
        Some(db_source.to_string_lossy().into_owned()),
        true,
    )?;

    let mut chunk_paths = Vec::new();
    if let Some(chunk_size) = config.chunk_size_bytes {
        chunk_paths = split_backup_into_chunks(&snapshot_dest, chunk_size)?;
        manifest.chunk_count = chunk_paths.len();
        manifest.chunk_size_bytes = Some(chunk_size);
    }

    let manifest_filename = format!("{}.manifest.json", filename);
    let manifest_path = safe_backup_file_path(&config.backup_dir, &manifest_filename)?;
    let manifest_sidecar_path = manifest.save_atomic(&manifest_path)?;

    Ok(HostBackupReceipt {
        backup_id: manifest.backup_id.clone(),
        primary_artifact_path: snapshot_dest,
        primary_sidecar_path: sqlite_receipt.sidecar_path.clone(),
        manifest_path,
        manifest_sidecar_path,
        sqlite_receipt: Some(sqlite_receipt),
        archive_path: None,
        chunk_paths,
        manifest,
    })
}

/// Creates a full host configuration & SQLite snapshot `.tar.gz` backup bundle
/// (`aetherflow-backup-<timestamp>.tar.gz`), its `.sha256` sidecar, and its versioned
/// `.manifest.json` (+ `.manifest.json.sha256`).
///
/// Safe against live SQLite corruption: if `config.sqlite_db_path` is present and exists on disk,
/// it is first snapshotted via `VACUUM INTO` / Online Backup API into a verified staging snapshot
/// inside an exclusive `0700` staging directory and packed into the archive under
/// `var/lib/aetherflow/aetherflow.sqlite` (never plain-copied).
/// All symlinks in `config_targets` (including ancestor symlinks) are rejected.
pub fn create_host_archive_backup(
    config: &HostBackupConfig,
    timestamp_slug: Option<&str>,
) -> HostBackupResult<HostBackupReceipt> {
    ensure_private_dir_all(&config.backup_dir, "backup_dir")?;

    let ts = timestamp_slug
        .map(|s| s.to_string())
        .unwrap_or_else(|| Utc::now().format("%Y-%m-%d-%H%M%S").to_string());
    let archive_filename = validate_backup_filename(&format!("aetherflow-backup-{}.tar.gz", ts))?;
    let archive_path = safe_backup_file_path(&config.backup_dir, &archive_filename)?;

    let mut manifest = BackupManifest::new(&config.app_version, &archive_filename)?;

    let (tmp_archive_path, tar_file) =
        create_unique_private_temp_file(&archive_path, "archive-tmp", "temporary tar.gz archive")?;

    let staging_dir = create_unique_private_staging_dir(
        &config.backup_dir,
        "archive-db",
        "host archive SQLite staging directory",
    )?;
    let staged_sqlite_path = staging_dir.join(format!("staged-db-{}.sqlite", ts));
    let mut sqlite_receipt_opt: Option<SqliteSnapshotReceipt> = None;

    let build_result: HostBackupResult<()> = (|| {
        let enc = GzEncoder::new(tar_file, Compression::fast());
        let mut tar_builder = Builder::new(enc);
        // Never follow symlinks when archiving host configuration directories
        tar_builder.follow_symlinks(false);

        if let Some(ref db_src) = config.sqlite_db_path {
            validate_no_parent_traversal(db_src, "sqlite_db_path")?;
            reject_if_symlink(db_src, "sqlite_db_path")?;
            let rel_db_in_archive = "var/lib/aetherflow/aetherflow.sqlite";
            let receipt = snapshot_sqlite_database(
                db_src,
                &staged_sqlite_path,
                rel_db_in_archive,
                &config.snapshot_options,
            )?;
            append_verified_file_to_tar(
                &mut tar_builder,
                &staging_dir,
                &staged_sqlite_path,
                Some(db_src),
                config.snapshot_options.trusted_source_uid,
                rel_db_in_archive,
                BackupTargetKind::SqliteSnapshot,
                Some(db_src.to_string_lossy().into_owned()),
                true,
                &mut manifest,
            )?;
            let _ = fs::remove_file(&receipt.sidecar_path);
            let _ = fs::remove_file(&staged_sqlite_path);
            manifest.sqlite_snapshot = Some(receipt.metadata.clone());
            sqlite_receipt_opt = Some(receipt);
        }

        for target in &config.config_targets {
            let norm_rel = validate_relative_backup_path(&target.archive_relative_path)?;
            validate_no_parent_traversal(&target.source_path, "target source_path")?;
            reject_if_symlink(&target.source_path, "backup target source_path")?;

            let meta = match fs::symlink_metadata(&target.source_path) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if target.required {
                        return Err(HostBackupError::PathValidation {
                            path: target.source_path.clone(),
                            reason: format!(
                                "required backup target '{}' does not exist",
                                target.archive_relative_path
                            ),
                        });
                    }
                    continue;
                }
                Err(e) => {
                    return Err(HostBackupError::io(
                        format!("inspecting target {}", target.source_path.display()),
                        e,
                    ));
                }
            };

            if meta.file_type().is_symlink() {
                return Err(HostBackupError::SymlinkRejected {
                    path: target.source_path.clone(),
                    reason: "backup target is a symbolic link".to_string(),
                });
            }

            if meta.is_file() {
                let rel_str = norm_rel.to_string_lossy().replace('\\', "/");
                let trusted_uid = if matches!(
                    rel_str.as_str(),
                    "var/lib/aetherflow/.master.creds" | "var/lib/aetherflow/oidc_rsa.pem"
                ) {
                    config.snapshot_options.trusted_source_uid
                } else {
                    None
                };
                append_verified_file_to_tar(
                    &mut tar_builder,
                    &staging_dir,
                    &target.source_path,
                    None,
                    trusted_uid,
                    &rel_str,
                    BackupTargetKind::ConfigFile,
                    target.logical_fhs_path.clone(),
                    target.required,
                    &mut manifest,
                )?;
            } else if meta.is_dir() {
                append_directory_tree_to_tar(
                    &mut tar_builder,
                    &staging_dir,
                    &target.source_path,
                    &target.source_path,
                    &norm_rel,
                    target.logical_fhs_path.as_deref(),
                    &mut manifest,
                )?;
            } else {
                return Err(HostBackupError::PathValidation {
                    path: target.source_path.clone(),
                    reason: "backup target is neither a regular file nor a directory".to_string(),
                });
            }
        }

        if manifest.entries.is_empty() {
            return Err(HostBackupError::InvalidConfig(
                "no valid configuration files or SQLite database found to back up".to_string(),
            ));
        }

        let gz_encoder = tar_builder
            .into_inner()
            .map_err(|err| HostBackupError::Archive {
                archive: archive_path.clone(),
                reason: format!("finalizing tar stream failed: {}", err),
            })?;
        let inner_file = gz_encoder
            .finish()
            .map_err(|err| HostBackupError::Archive {
                archive: archive_path.clone(),
                reason: format!("finalizing gzip stream failed: {}", err),
            })?;
        inner_file.sync_all().map_err(|err| {
            HostBackupError::io(
                format!("syncing temporary archive {}", tmp_archive_path.display()),
                err,
            )
        })?;

        Ok(())
    })();

    let _ = fs::remove_file(&staged_sqlite_path);
    let _ = fs::remove_file(checksum_sidecar_path(&staged_sqlite_path));
    let _ = fs::remove_dir_all(&staging_dir);

    if let Err(err) = build_result {
        let _ = fs::remove_file(&tmp_archive_path);
        return Err(err);
    }

    if let Err(err) = reject_if_symlink(&archive_path, "backup archive path") {
        let _ = fs::remove_file(&tmp_archive_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_archive_path, &archive_path) {
        let _ = fs::remove_file(&tmp_archive_path);
        return Err(HostBackupError::io(
            format!(
                "activating backup archive {} -> {}",
                tmp_archive_path.display(),
                archive_path.display()
            ),
            err,
        ));
    }

    if let Some(archive_parent) = archive_path.parent() {
        sync_parent_directory(archive_parent, "activating backup archive")?;
    }

    if let Err(verify_err) = verify_tar_gz_against_manifest_with_trusted_uid(
        &archive_path,
        &manifest,
        config.snapshot_options.trusted_source_uid,
    ) {
        let _ = fs::remove_file(&archive_path);
        return Err(verify_err);
    }

    let post_activate: HostBackupResult<HostBackupReceipt> = (|| {
        let (primary_sidecar_path, _, _) = write_sha256_sidecar(&archive_path)?;

        let mut chunk_paths = Vec::new();
        if let Some(chunk_size) = config.chunk_size_bytes {
            chunk_paths = split_backup_into_chunks(&archive_path, chunk_size)?;
            manifest.chunk_count = chunk_paths.len();
            manifest.chunk_size_bytes = Some(chunk_size);
        }

        let manifest_filename = format!("{}.manifest.json", archive_filename);
        let manifest_path = safe_backup_file_path(&config.backup_dir, &manifest_filename)?;
        let manifest_sidecar_path = manifest.save_atomic(&manifest_path)?;

        Ok(HostBackupReceipt {
            backup_id: manifest.backup_id.clone(),
            primary_artifact_path: archive_path.clone(),
            primary_sidecar_path,
            manifest_path,
            manifest_sidecar_path,
            sqlite_receipt: sqlite_receipt_opt,
            archive_path: Some(archive_path.clone()),
            chunk_paths,
            manifest,
        })
    })();

    if post_activate.is_err() {
        let _ = fs::remove_file(&archive_path);
        let _ = fs::remove_file(PathBuf::from(format!("{}.sha256", archive_path.display())));
    }

    post_activate
}

type StagedSnapshotDigestAndAttrs = (
    String,
    u64,
    Option<u32>,
    Option<u32>,
    Option<u32>,
    Option<(u64, u64)>,
);

fn snapshot_file_once_into_staging(
    source_path: &Path,
    staged_path: &Path,
    trusted_source_uid: Option<u32>,
) -> HostBackupResult<StagedSnapshotDigestAndAttrs> {
    if let Some(parent) = staged_path.parent() {
        open_or_create_dir_nofollow(parent, 0o700, "backup staging parent directory")?;
    }
    let (mut source_file, fd_mode, fd_uid, fd_gid) =
        open_existing_regular_file_nofollow(source_path, trusted_source_uid, "backup source file")?
            .ok_or_else(|| HostBackupError::PathValidation {
                path: source_path.to_path_buf(),
                reason: "backup source file does not exist".to_string(),
            })?;
    let mut open_opts = fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
        open_opts.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let mut staged_file = open_opts.open(staged_path).map_err(|err| {
        HostBackupError::io(
            format!("creating staged snapshot {}", staged_path.display()),
            err,
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total_bytes = 0u64;
    loop {
        let bytes_read = source_file.read(&mut buffer).map_err(|err| {
            HostBackupError::io(
                format!("reading source file {}", source_path.display()),
                err,
            )
        })?;
        if bytes_read == 0 {
            break;
        }
        staged_file
            .write_all(&buffer[..bytes_read])
            .map_err(|err| {
                HostBackupError::io(
                    format!("writing staged snapshot {}", staged_path.display()),
                    err,
                )
            })?;
        hasher.update(&buffer[..bytes_read]);
        total_bytes += bytes_read as u64;
    }
    staged_file.sync_all().map_err(|err| {
        HostBackupError::io(
            format!("syncing staged snapshot {}", staged_path.display()),
            err,
        )
    })?;
    #[cfg(unix)]
    let staged_dev_ino = {
        use std::os::unix::fs::MetadataExt;
        staged_file
            .metadata()
            .ok()
            .map(|meta_info| (meta_info.dev(), meta_info.ino()))
    };
    #[cfg(not(unix))]
    let staged_dev_ino: Option<(u64, u64)> = None;
    #[cfg(unix)]
    let (unix_mode, unix_uid, unix_gid) = (Some(fd_mode & 0o7777), Some(fd_uid), Some(fd_gid));
    #[cfg(not(unix))]
    let (unix_mode, unix_uid, unix_gid) = {
        let _ = (fd_mode, fd_uid, fd_gid);
        (None, None, None)
    };
    Ok((
        hex::encode(hasher.finalize()),
        total_bytes,
        unix_mode,
        unix_uid,
        unix_gid,
        staged_dev_ino,
    ))
}

#[allow(clippy::too_many_arguments)]
fn append_verified_file_to_tar(
    tar_builder: &mut Builder<GzEncoder<File>>,
    staging_dir: &Path,
    disk_path: &Path,
    metadata_source_path: Option<&Path>,
    trusted_metadata_uid: Option<u32>,
    archive_rel_path: &str,
    kind: BackupTargetKind,
    logical_target_path: Option<String>,
    required: bool,
    manifest: &mut BackupManifest,
) -> HostBackupResult<()> {
    reject_if_symlink(disk_path, "archive member")?;
    let attr_path = metadata_source_path.unwrap_or(disk_path);
    reject_if_symlink(attr_path, "archive member metadata source")?;
    let norm_rel = validate_relative_backup_path(archive_rel_path)?;

    let (
        staged_payload_path,
        sha256,
        size_bytes,
        unix_mode,
        unix_uid,
        unix_gid,
        expected_dev_ino,
        cleanup_staged,
    ) = if kind == BackupTargetKind::SqliteSnapshot {
        #[cfg(unix)]
        let disk_dev_ino = {
            use std::os::unix::fs::MetadataExt;
            fs::symlink_metadata(disk_path)
                .ok()
                .map(|meta_info| (meta_info.dev(), meta_info.ino()))
        };
        #[cfg(not(unix))]
        let disk_dev_ino: Option<(u64, u64)> = None;
        let entry = manifest
            .add_file_with_metadata_source_and_trusted_uid(
                archive_rel_path.to_string(),
                disk_path,
                metadata_source_path,
                trusted_metadata_uid,
                kind,
                logical_target_path,
                required,
            )?
            .clone();
        (
            disk_path.to_path_buf(),
            entry.sha256,
            entry.size_bytes,
            entry.unix_mode,
            entry.unix_uid,
            entry.unix_gid,
            disk_dev_ino,
            false,
        )
    } else {
        let staged_member_path = staging_dir.join("members").join(&norm_rel);
        let (digest, byte_len, src_mode, src_uid, src_gid, staged_dev_ino) =
            snapshot_file_once_into_staging(disk_path, &staged_member_path, trusted_metadata_uid)?;
        let effective_mode = if matches!(
            archive_rel_path,
            "var/lib/aetherflow/.master.creds" | "var/lib/aetherflow/oidc_rsa.pem"
        ) {
            Some(0o600)
        } else {
            src_mode
        };
        let entry = BackupManifestEntry {
            relative_path: archive_rel_path.to_string(),
            logical_target_path,
            kind,
            sha256: digest.clone(),
            size_bytes: byte_len,
            unix_mode: effective_mode,
            unix_uid: src_uid,
            unix_gid: src_gid,
            required,
        };
        entry.validate()?;
        manifest.entries.push(entry);
        (
            staged_member_path,
            digest,
            byte_len,
            effective_mode,
            src_uid,
            src_gid,
            staged_dev_ino,
            true,
        )
    };

    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(size_bytes);
    header.set_mode(unix_mode.unwrap_or(0o600) & 0o7777);
    if let Some(uid_val) = unix_uid {
        header.set_uid(u64::from(uid_val));
    }
    if let Some(gid_val) = unix_gid {
        header.set_gid(u64::from(gid_val));
    }
    header.set_cksum();

    let append_res = (|| -> HostBackupResult<()> {
        let (mut payload_file, _, _, _) = open_existing_regular_file_nofollow(
            &staged_payload_path,
            None,
            "staged archive payload",
        )?
        .ok_or_else(|| HostBackupError::PathValidation {
            path: staged_payload_path.clone(),
            reason: "staged archive payload file does not exist".to_string(),
        })?;
        #[cfg(unix)]
        if let Some((exp_dev, exp_ino)) = expected_dev_ino {
            use std::os::unix::fs::MetadataExt;
            let current_meta = payload_file.metadata().map_err(|err| {
                HostBackupError::io(
                    format!(
                        "fstat staged archive payload {}",
                        staged_payload_path.display()
                    ),
                    err,
                )
            })?;
            if current_meta.dev() != exp_dev || current_meta.ino() != exp_ino {
                return Err(HostBackupError::PathValidation {
                    path: staged_payload_path.clone(),
                    reason: "staged archive payload inode changed before tar append".to_string(),
                });
            }
        }
        #[cfg(not(unix))]
        let _ = expected_dev_ino;
        let (actual_digest, actual_len) =
            crate::verify::compute_reader_sha256(&mut payload_file, &staged_payload_path)?;
        if actual_len != size_bytes || !actual_digest.eq_ignore_ascii_case(&sha256) {
            return Err(HostBackupError::ChecksumMismatch {
                artifact: archive_rel_path.to_string(),
                expected: sha256.to_ascii_lowercase(),
                actual: actual_digest,
            });
        }
        use std::io::{Seek, SeekFrom};
        payload_file.seek(SeekFrom::Start(0)).map_err(|err| {
            HostBackupError::io(
                format!(
                    "rewinding staged archive payload {}",
                    staged_payload_path.display()
                ),
                err,
            )
        })?;
        tar_builder
            .append_data(&mut header, archive_rel_path, &mut payload_file)
            .map_err(|err| HostBackupError::Archive {
                archive: disk_path.to_path_buf(),
                reason: format!("appending '{}' to tar failed: {}", archive_rel_path, err),
            })?;
        Ok(())
    })();

    if cleanup_staged {
        let _ = fs::remove_file(&staged_payload_path);
    }
    append_res
}

fn append_directory_tree_to_tar(
    tar_builder: &mut Builder<GzEncoder<File>>,
    staging_dir: &Path,
    root_dir: &Path,
    current_dir: &Path,
    archive_prefix: &Path,
    logical_fhs_prefix: Option<&str>,
    manifest: &mut BackupManifest,
) -> HostBackupResult<()> {
    reject_symlink_chain(root_dir, current_dir)?;

    let mut entries: Vec<_> = fs::read_dir(current_dir)
        .map_err(|err| {
            HostBackupError::io(format!("reading directory {}", current_dir.display()), err)
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| {
            HostBackupError::io(
                format!("iterating directory {}", current_dir.display()),
                err,
            )
        })?;

    entries.sort_by_key(|dir_entry| dir_entry.file_name());

    for entry in entries {
        let entry_name_str = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if entry_name_str == ".restore-provenance"
            || entry_name_str.starts_with(".rollback-restore.")
            || entry_name_str.starts_with(".staging-restore.")
        {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| HostBackupError::io(format!("stat {}", path.display()), err))?;

        if meta.file_type().is_symlink() {
            return Err(HostBackupError::SymlinkRejected {
                path,
                reason: "symlink inside backed-up configuration directory is forbidden".to_string(),
            });
        }

        let rel_from_root =
            path.strip_prefix(root_dir)
                .map_err(|_| HostBackupError::PathValidation {
                    path: path.clone(),
                    reason: "failed to strip directory root prefix".to_string(),
                })?;
        let combined_rel = archive_prefix.join(rel_from_root);
        let rel_str = combined_rel.to_string_lossy().replace('\\', "/");

        if meta.is_dir() {
            append_directory_tree_to_tar(
                tar_builder,
                staging_dir,
                root_dir,
                &path,
                archive_prefix,
                logical_fhs_prefix,
                manifest,
            )?;
        } else if meta.is_file() {
            let logical = logical_fhs_prefix.map(|prefix| {
                let sub = rel_from_root.to_string_lossy().replace('\\', "/");
                format!("{}/{}", prefix.trim_end_matches('/'), sub)
            });
            append_verified_file_to_tar(
                tar_builder,
                staging_dir,
                &path,
                None,
                None,
                &rel_str,
                BackupTargetKind::ConfigDirectoryEntry,
                logical,
                true,
                manifest,
            )?;
        } else {
            return Err(HostBackupError::PathValidation {
                path,
                reason:
                    "special non-regular file inside backed-up configuration directory is forbidden"
                        .to_string(),
            });
        }
    }

    Ok(())
}

/// Lists all `.sqlite` and `.tar.gz` backup artifacts in `backup_dir`, reporting their
/// `.sha256` sidecar status, `.manifest.json` presence, and exact 5-digit `.part.NNNNN`
/// non-symlink regular file chunk counts.
pub fn list_backup_inventory(backup_dir: &Path) -> HostBackupResult<Vec<BackupInventoryItem>> {
    list_backup_inventory_with_trusted_uid(backup_dir, None)
}

fn list_backup_inventory_with_trusted_uid(
    backup_dir: &Path,
    trusted_uid: Option<u32>,
) -> HostBackupResult<Vec<BackupInventoryItem>> {
    validate_no_parent_traversal(backup_dir, "backup_dir")?;
    if !backup_dir.exists() {
        return Ok(Vec::new());
    }
    reject_if_symlink(backup_dir, "backup_dir")?;

    let mut all_entries = Vec::new();
    for entry in fs::read_dir(backup_dir)
        .map_err(|e| HostBackupError::io(format!("reading {}", backup_dir.display()), e))?
    {
        let entry = entry.map_err(|e| HostBackupError::io("reading dir entry", e))?;
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let is_regular_non_symlink = meta.is_file() && !meta.file_type().is_symlink();
        all_entries.push((
            entry.file_name().to_string_lossy().into_owned(),
            path,
            meta,
            is_regular_non_symlink,
        ));
    }

    let mut items = Vec::new();
    for (name, path, meta, is_regular_non_symlink) in &all_entries {
        if !*is_regular_non_symlink || !is_backup_primary_name(name) {
            continue;
        }

        let modified_at = meta
            .modified()
            .ok()
            .map(|m| DateTime::<Utc>::from(m).to_rfc3339())
            .unwrap_or_else(|| Utc::now().to_rfc3339());

        let sidecar = checksum_sidecar_path(path);
        let checksum_sha256 = crate::verify::read_verified_text_file_nofollow(
            &sidecar,
            trusted_uid,
            16 * 1024,
            "checksum sidecar",
        )
        .ok()
        .flatten()
        .and_then(|raw_sidecar| crate::verify::parse_sha256_sidecar_str(&raw_sidecar).ok());

        let manifest_path = backup_dir.join(format!("{}.manifest.json", name));
        let manifest_present = match fs::symlink_metadata(&manifest_path) {
            Ok(m_meta) => m_meta.is_file() && !m_meta.file_type().is_symlink(),
            Err(_) => false,
        };

        let chunk_count = all_entries
            .iter()
            .filter(|(other_name, _, _, other_regular)| {
                *other_regular && parse_exact_chunk_index(name, other_name).is_some()
            })
            .count();

        items.push(BackupInventoryItem {
            filename: name.clone(),
            path: path.clone(),
            size_bytes: meta.len(),
            modified_at,
            checksum_present: checksum_sha256.is_some(),
            checksum_sha256,
            manifest_present,
            chunk_count,
        });
    }

    items.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.filename.cmp(&a.filename))
    });
    Ok(items)
}

/// Deletes a specific backup artifact along with its `.sha256` sidecar, `.manifest.json`,
/// `.manifest.json.sha256`, and any exact 5-digit `.part.NNNNN` regular non-symlink chunk files
/// inside `backup_dir`.
///
/// # Security Invariants
/// 1. Only inventoried primary backup artifacts (`list_backup_inventory(backup_dir)`) ending in
///    `.sqlite` or `.tar.gz` may be deleted — arbitrary files in `backup_dir` (such as `.conf`,
///    `.db`, `.env`, lockfiles, or non-backup files) are rejected.
/// 2. The primary artifact MUST have a valid, matching `.sha256` sidecar (`verify_file_with_sidecar_and_trusted_uid`),
///    and if `<filename>.manifest.json` exists it must pass `BackupManifest::load_from_path(..., true)`
///    with `manifest.primary_artifact == filename`.
/// 3. Uses dirfd-relative `unlink_file_at_destination` (`unlinkat` on Unix) after rejecting symlinks.
pub fn delete_backup_artifacts(
    backup_dir: &Path,
    filename: &str,
) -> HostBackupResult<Vec<PathBuf>> {
    delete_backup_artifacts_inner(backup_dir, filename, None, None)
}

/// [`delete_backup_artifacts`] bound to the generation the caller verified. Fails with
/// [`HostBackupError::GenerationChanged`], removing nothing, when `filename` now refers to
/// different content or a different file. Hold the maintenance lock across verification and
/// this call.
pub fn delete_backup_generation(
    backup_dir: &Path,
    filename: &str,
    trusted_uid: Option<u32>,
    expected: &BackupGeneration,
) -> HostBackupResult<Vec<PathBuf>> {
    delete_backup_artifacts_inner(backup_dir, filename, trusted_uid, Some(expected))
}

fn delete_backup_artifacts_inner(
    backup_dir: &Path,
    filename: &str,
    trusted_uid: Option<u32>,
    expected: Option<&BackupGeneration>,
) -> HostBackupResult<Vec<PathBuf>> {
    let clean_filename = validate_backup_filename(filename)?;
    if !(clean_filename.ends_with(".sqlite") || clean_filename.ends_with(".tar.gz")) {
        return Err(HostBackupError::PathValidation {
            path: backup_dir.join(&clean_filename),
            reason: format!(
                "refusing to delete '{}': only inventoried .sqlite or .tar.gz backup artifacts may be deleted",
                clean_filename
            ),
        });
    }

    let primary = safe_backup_file_path(backup_dir, &clean_filename)?;
    let primary_meta = match fs::symlink_metadata(&primary) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(HostBackupError::PathValidation {
                path: primary,
                reason: "backup file not found".to_string(),
            });
        }
        Err(e) => {
            return Err(HostBackupError::io(
                format!("stat backup file {}", primary.display()),
                e,
            ));
        }
    };
    if primary_meta.file_type().is_symlink() {
        return Err(HostBackupError::SymlinkRejected {
            path: primary,
            reason: "backup file is a symbolic link".to_string(),
        });
    }
    if !primary_meta.is_file() {
        return Err(HostBackupError::PathValidation {
            path: primary,
            reason: "backup path is not a regular file".to_string(),
        });
    }

    // Require the target file to be present in the verified backup inventory for `backup_dir`
    let inventory = list_backup_inventory_with_trusted_uid(backup_dir, trusted_uid)?;
    let inv_item = inventory
        .iter()
        .find(|item| item.filename == clean_filename)
        .ok_or_else(|| HostBackupError::PathValidation {
            path: primary.clone(),
            reason: format!(
                "refusing to delete '{}': file is not a registered backup artifact in inventory",
                clean_filename
            ),
        })?;

    if !inv_item.checksum_present {
        return Err(HostBackupError::MissingChecksumSidecar {
            artifact: primary.clone(),
            sidecar_path: checksum_sidecar_path(&primary),
        });
    }

    // Verify primary artifact against its `.sha256` sidecar before allowing deletion
    let verified_sidecar = verify_file_with_sidecar_and_trusted_uid(&primary, trusted_uid)?;
    if expected.is_some_and(|generation| {
        !generation
            .sha256
            .eq_ignore_ascii_case(&verified_sidecar.actual_sha256)
    }) {
        return Err(HostBackupError::GenerationChanged { path: primary });
    }

    // If a companion `.manifest.json` exists, verify its `.sha256` sidecar and `primary_artifact` binding
    let manifest_companion = backup_dir.join(format!("{}.manifest.json", clean_filename));
    if manifest_companion.exists() {
        let loaded_manifest = BackupManifest::load_from_path_with_trusted_uid(
            &manifest_companion,
            true,
            trusted_uid,
        )?;
        if loaded_manifest.primary_artifact != clean_filename {
            return Err(HostBackupError::InvalidManifest(format!(
                "refusing to delete '{}': companion manifest primary_artifact is '{}'",
                clean_filename, loaded_manifest.primary_artifact
            )));
        }
    }

    let mut to_remove = vec![primary.clone()];
    let companions = [
        checksum_sidecar_path(&primary),
        manifest_companion,
        backup_dir.join(format!("{}.manifest.json.sha256", clean_filename)),
    ];

    for c in companions {
        match fs::symlink_metadata(&c) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(HostBackupError::SymlinkRejected {
                        path: c,
                        reason: "backup companion file is a symbolic link".to_string(),
                    });
                }
                if meta.is_file() {
                    to_remove.push(c);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(HostBackupError::io(
                    format!("stat companion file {}", c.display()),
                    e,
                ));
            }
        }
    }

    let mut chunk_candidates: Vec<(usize, PathBuf)> = Vec::new();
    for entry in fs::read_dir(backup_dir)
        .map_err(|e| HostBackupError::io(format!("reading {}", backup_dir.display()), e))?
    {
        let entry = entry.map_err(|e| HostBackupError::io("reading dir entry", e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(idx) = parse_exact_chunk_index(&clean_filename, &name) {
            let p = entry.path();
            let meta = fs::symlink_metadata(&p)
                .map_err(|e| HostBackupError::io(format!("stat chunk {}", p.display()), e))?;
            if meta.file_type().is_symlink() {
                return Err(HostBackupError::SymlinkRejected {
                    path: p,
                    reason: "backup chunk file is a symbolic link".to_string(),
                });
            }
            if meta.is_file() {
                chunk_candidates.push((idx, p));
            }
        }
    }
    chunk_candidates.sort_by_key(|(idx, _)| *idx);
    for (_, p) in chunk_candidates {
        to_remove.push(p);
    }

    // Last check before the first unlink: the name must still be the verified file.
    if let Some(generation) = expected {
        use std::os::unix::fs::MetadataExt;
        let current = fs::symlink_metadata(&primary)
            .map_err(|e| HostBackupError::io(format!("stat {}", primary.display()), e))?;
        if (current.dev(), current.ino()) != (generation.device, generation.inode) {
            return Err(HostBackupError::GenerationChanged { path: primary });
        }
    }

    let mut removed = Vec::with_capacity(to_remove.len());
    for c in to_remove {
        crate::verify::unlink_file_at_destination(&c, "deleting verified backup artifact")?;
        removed.push(c);
    }

    Ok(removed)
}

/// Prunes backups in `backup_dir` beyond `max_retained` that are older than `retention_days`,
/// removing their companion `.sha256`, `.manifest.json`, and `.part.NNNNN` files.
pub fn prune_backup_inventory(
    backup_dir: &Path,
    max_retained: usize,
    retention_days: i64,
) -> HostBackupResult<Vec<String>> {
    let items = list_backup_inventory(backup_dir)?;
    if items.len() <= max_retained {
        return Ok(Vec::new());
    }

    let cutoff = Utc::now() - ChronoDuration::days(retention_days.max(0));
    let mut pruned = Vec::new();

    for item in items.into_iter().skip(max_retained) {
        if let Ok(parsed_ts) = DateTime::parse_from_rfc3339(&item.modified_at) {
            if parsed_ts.with_timezone(&Utc) > cutoff {
                continue;
            }
        }
        let _ = delete_backup_artifacts(backup_dir, &item.filename)?;
        pruned.push(item.filename);
    }

    Ok(pruned)
}

/// Verifies an existing backup artifact on disk (`<filename>.sha256` + optional `<filename>.manifest.json`),
/// including:
/// 1. Primary artifact `.sha256` sidecar verification.
/// 2. Manifest `.sha256` sidecar and schema/cross-entry validation (when `<filename>.manifest.json` exists).
/// 3. Primary artifact filename match against `manifest.primary_artifact`.
/// 4. Standalone SQLite snapshot SHA-256, byte size, `PRAGMA quick_check`, and `user_version` verification
///    for `.sqlite` primary artifacts, or full streaming `.tar.gz` member SHA-256/size/entry verification
///    against `manifest` for `.tar.gz` primary artifacts.
/// 5. Exact `.part.00000`..`.part.<N-1>` chunk existence, non-symlink regular file checks, chunk size
///    bounds, total byte size, and concatenated SHA-256 digest matching the primary artifact.
pub fn verify_backup_artifact(
    backup_dir: &Path,
    filename: &str,
) -> HostBackupResult<(crate::verify::ChecksumVerification, Option<BackupManifest>)> {
    verify_backup_artifact_with_trusted_uid(backup_dir, filename, None)
}

pub fn verify_backup_artifact_with_trusted_uid(
    backup_dir: &Path,
    filename: &str,
    trusted_uid: Option<u32>,
) -> HostBackupResult<(crate::verify::ChecksumVerification, Option<BackupManifest>)> {
    let artifact_path = safe_backup_file_path(backup_dir, filename)?;
    let checksum_res = verify_file_with_sidecar_and_trusted_uid(&artifact_path, trusted_uid)?;

    let manifest_path = backup_dir.join(format!("{}.manifest.json", filename));
    reject_symlink_chain(backup_dir, &manifest_path)?;
    let manifest_opt = if manifest_path.exists() {
        Some(BackupManifest::load_from_path_with_trusted_uid(
            &manifest_path,
            true,
            trusted_uid,
        )?)
    } else {
        None
    };

    let mut disk_chunks: Vec<(usize, PathBuf)> = Vec::new();
    for entry in fs::read_dir(backup_dir)
        .map_err(|err| HostBackupError::io(format!("reading {}", backup_dir.display()), err))?
    {
        let entry = entry.map_err(|err| HostBackupError::io("reading dir entry", err))?;
        let entry_name = entry.file_name().to_string_lossy().into_owned();
        if let Some(idx) = parse_exact_chunk_index(filename, &entry_name) {
            let chunk_path = entry.path();
            reject_symlink_chain(backup_dir, &chunk_path)?;
            let meta = fs::symlink_metadata(&chunk_path).map_err(|err| {
                HostBackupError::io(format!("stat chunk {}", chunk_path.display()), err)
            })?;
            if meta.file_type().is_symlink() {
                return Err(HostBackupError::SymlinkRejected {
                    path: chunk_path,
                    reason: "backup chunk file is a symbolic link".to_string(),
                });
            }
            if !meta.is_file() {
                return Err(HostBackupError::ChunkError {
                    artifact: artifact_path.clone(),
                    reason: format!(
                        "chunk path '{}' is not a regular file",
                        chunk_path.display()
                    ),
                });
            }
            disk_chunks.push((idx, chunk_path));
        }
    }
    disk_chunks.sort_by_key(|(idx, _)| *idx);

    if let Some(ref manifest_val) = manifest_opt {
        if manifest_val.primary_artifact != filename {
            return Err(HostBackupError::InvalidManifest(format!(
                "manifest primary_artifact '{}' does not match verified filename '{}'",
                manifest_val.primary_artifact, filename
            )));
        }

        if filename.ends_with(".tar.gz") {
            verify_tar_gz_against_manifest_with_trusted_uid(
                &artifact_path,
                manifest_val,
                trusted_uid,
            )?;
        } else if filename.ends_with(".sqlite") {
            let Some(ref snap) = manifest_val.sqlite_snapshot else {
                return Err(HostBackupError::InvalidManifest(format!(
                    "SQLite backup artifact '{}' is missing sqlite_snapshot metadata in manifest",
                    filename
                )));
            };
            if snap.snapshot_relative_path != filename {
                return Err(HostBackupError::InvalidManifest(format!(
                    "sqlite_snapshot relative_path '{}' does not match SQLite backup filename '{}'",
                    snap.snapshot_relative_path, filename
                )));
            }
            if !checksum_res
                .actual_sha256
                .eq_ignore_ascii_case(&snap.sha256)
            {
                return Err(HostBackupError::ChecksumMismatch {
                    artifact: artifact_path.display().to_string(),
                    expected: snap.sha256.clone(),
                    actual: checksum_res.actual_sha256.clone(),
                });
            }
            if checksum_res.size_bytes != snap.size_bytes {
                return Err(HostBackupError::InvalidManifest(format!(
                    "SQLite artifact '{}' size_bytes ({}) does not match manifest ({})",
                    filename, checksum_res.size_bytes, snap.size_bytes
                )));
            }
            let (uv, _, _) =
                verify_sqlite_snapshot_integrity_with_trusted_uid(&artifact_path, trusted_uid)?;
            if uv != snap.sqlite_user_version {
                return Err(HostBackupError::InvalidManifest(format!(
                    "SQLite artifact '{}' user_version ({}) does not match manifest ({})",
                    filename, uv, snap.sqlite_user_version
                )));
            }
        } else if let Some(entry) = manifest_val
            .entries
            .iter()
            .find(|manifest_entry| manifest_entry.relative_path == filename)
        {
            if !checksum_res
                .actual_sha256
                .eq_ignore_ascii_case(&entry.sha256)
            {
                return Err(HostBackupError::ChecksumMismatch {
                    artifact: artifact_path.display().to_string(),
                    expected: entry.sha256.clone(),
                    actual: checksum_res.actual_sha256.clone(),
                });
            }
            if checksum_res.size_bytes != entry.size_bytes {
                return Err(HostBackupError::InvalidManifest(format!(
                    "artifact '{}' size_bytes ({}) does not match manifest entry ({})",
                    filename, checksum_res.size_bytes, entry.size_bytes
                )));
            }
        }

        if manifest_val.chunk_count != disk_chunks.len() {
            return Err(HostBackupError::ChunkError {
                artifact: artifact_path.clone(),
                reason: format!(
                    "manifest declared {} chunks, but found {} chunk files on disk",
                    manifest_val.chunk_count,
                    disk_chunks.len()
                ),
            });
        }
    } else if filename.ends_with(".sqlite") {
        let _ = verify_sqlite_snapshot_integrity_with_trusted_uid(&artifact_path, trusted_uid)?;
    }

    if !disk_chunks.is_empty() {
        let declared_chunk_size = manifest_opt
            .as_ref()
            .and_then(|manifest_val| manifest_val.chunk_size_bytes);
        verify_chunks_against_primary(
            &artifact_path,
            &disk_chunks,
            &checksum_res.actual_sha256,
            checksum_res.size_bytes,
            declared_chunk_size,
            trusted_uid,
        )?;
    }

    Ok((checksum_res, manifest_opt))
}

/// Streams all sequential `.part.NNNNN` chunks in order, verifying contiguous indices `0..N`,
/// per-chunk byte size against `declared_chunk_size` (if present), total byte length, and overall
/// SHA-256 digest against the primary artifact.
fn verify_chunks_against_primary(
    artifact_path: &Path,
    disk_chunks: &[(usize, PathBuf)],
    expected_sha256: &str,
    expected_total_size: u64,
    declared_chunk_size: Option<u64>,
    trusted_uid: Option<u32>,
) -> HostBackupResult<()> {
    let total_chunks = disk_chunks.len();
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total_bytes = 0u64;

    for (pos, (idx, part_path)) in disk_chunks.iter().enumerate() {
        if *idx != pos {
            return Err(HostBackupError::ChunkError {
                artifact: artifact_path.to_path_buf(),
                reason: format!(
                    "non-contiguous chunk sequence: expected .part.{:05}, found .part.{:05}",
                    pos, idx
                ),
            });
        }
        let (mut chunk_file, _) = crate::verify::open_verified_regular_file_for_read(
            part_path,
            trusted_uid,
            "backup chunk file",
        )?
        .ok_or_else(|| HostBackupError::ChunkError {
            artifact: artifact_path.to_path_buf(),
            reason: format!("chunk '{}' disappeared during open", part_path.display()),
        })?;
        let mut part_bytes = 0u64;
        loop {
            let count = chunk_file.read(&mut buf).map_err(|err| {
                HostBackupError::io(format!("reading chunk {}", part_path.display()), err)
            })?;
            if count == 0 {
                break;
            }
            hasher.update(&buf[..count]);
            part_bytes += count as u64;
        }
        if part_bytes == 0 {
            return Err(HostBackupError::ChunkError {
                artifact: artifact_path.to_path_buf(),
                reason: format!("chunk '{}' is empty (0 bytes)", part_path.display()),
            });
        }
        if let Some(chunk_sz) = declared_chunk_size {
            if pos + 1 < total_chunks && part_bytes != chunk_sz {
                return Err(HostBackupError::ChunkError {
                    artifact: artifact_path.to_path_buf(),
                    reason: format!(
                        "non-final chunk '{}' has size {} bytes (expected chunk_size_bytes {})",
                        part_path.display(),
                        part_bytes,
                        chunk_sz
                    ),
                });
            }
            if pos + 1 == total_chunks && part_bytes > chunk_sz {
                return Err(HostBackupError::ChunkError {
                    artifact: artifact_path.to_path_buf(),
                    reason: format!(
                        "final chunk '{}' has size {} bytes exceeding chunk_size_bytes {}",
                        part_path.display(),
                        part_bytes,
                        chunk_sz
                    ),
                });
            }
        }
        total_bytes += part_bytes;
    }

    if total_bytes != expected_total_size {
        return Err(HostBackupError::ChunkError {
            artifact: artifact_path.to_path_buf(),
            reason: format!(
                "chunk total size mismatch: chunks sum to {} bytes, primary artifact is {} bytes",
                total_bytes, expected_total_size
            ),
        });
    }

    let actual_sha = hex::encode(hasher.finalize());
    if !actual_sha.eq_ignore_ascii_case(expected_sha256) {
        return Err(HostBackupError::ChecksumMismatch {
            artifact: format!("{} (chunks)", artifact_path.display()),
            expected: expected_sha256.to_ascii_lowercase(),
            actual: actual_sha,
        });
    }

    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Host Maintenance Script Ownership & Classification Registry
// ─────────────────────────────────────────────────────────────────────────────

/// Architectural ownership tier for legacy `packages/system/*` host maintenance scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceOwnerCrate {
    /// Owned by `af-host`: backup/snapshot/manifest/verification/restore preflight foundations.
    AfHost,
    /// Owned by `af-runner`: privileged root socket daemon IPC (`setdisk`, `af-systemd-sandbox`, `/etc/hosts`).
    AfRunner,
    /// Owned by `af-services`: background Tokio workers & config mutators (`af-heal` watchdog, smart backup scheduler).
    AfServices,
    /// Owned by `af-release`: atomic single-binary release deployment & rollback (`release-manager.sh`, `updateAetherFlow`).
    AfRelease,
    /// Retained as an external shell/Python script (legacy interactive CLI or third-party app helper).
    RetainedSystemScript,
}

/// Ownership record documenting how each `packages/system/*` script maps into the Rust workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceHelperOwnership {
    pub script_path: &'static str,
    pub owner: MaintenanceOwnerCrate,
    pub rust_replacement_or_entry: &'static str,
    pub destructive_or_privileged: bool,
    pub rationale: &'static str,
}

/// Returns the canonical ownership table for all tracked `packages/system/*` maintenance helpers.
///
/// Note: legacy `packages/system/af-heal` was retired and removed from disk once
/// `af_services::workers::start_heal_worker` fully replaced it in Rust.
pub const fn maintenance_helper_ownership_registry() -> &'static [MaintenanceHelperOwnership] {
    &[
        MaintenanceHelperOwnership {
            script_path: "packages/system/af-backup",
            owner: MaintenanceOwnerCrate::AfHost,
            rust_replacement_or_entry: "af_host::{create_sqlite_snapshot_backup, create_host_archive_backup, verify_backup_artifact, preflight_restore_directory, preflight_tar_gz_archive}",
            destructive_or_privileged: true,
            rationale: "Shared backup foundation in af-host provides versioned manifests, WAL-safe SQLite snapshots, SHA-256 sidecars, chunk split/assemble, and non-destructive restore preflight.",
        },
        MaintenanceHelperOwnership {
            script_path: "packages/system/af-systemd-sandbox",
            owner: MaintenanceOwnerCrate::AfRunner,
            rust_replacement_or_entry: "af_runner::{apply_package_sandbox_local, render_systemd_sandbox_dropin}",
            destructive_or_privileged: true,
            rationale: "Privileged systemd drop-in generation and daemon-reload execution belong to the root runner daemon.",
        },
        MaintenanceHelperOwnership {
            script_path: "packages/system/setdisk",
            owner: MaintenanceOwnerCrate::AfRunner,
            rust_replacement_or_entry: "af_runner::{execute_set_quota_local, parse_quota_size_to_1k_blocks}",
            destructive_or_privileged: true,
            rationale: "Linux filesystem quota enforcement (setquota) requires root privileges inside af-runner.",
        },
        MaintenanceHelperOwnership {
            script_path: "packages/system/updateAetherFlow",
            owner: MaintenanceOwnerCrate::AfRelease,
            rust_replacement_or_entry: "af_release + deploy/release-manager.sh",
            destructive_or_privileged: true,
            rationale: "Control-plane upgrades, SQLite pre-upgrade snapshots, and atomic symlink swaps are owned by af-release.",
        },
        MaintenanceHelperOwnership {
            script_path: "packages/system/af-certbot-sync",
            owner: MaintenanceOwnerCrate::RetainedSystemScript,
            rust_replacement_or_entry: "af_runner::update_hosts_file_local (for /etc/hosts) + systemd timer for certbot",
            destructive_or_privileged: true,
            rationale: "Internal .aether.local hosts reconciliation is handled in af-runner/af-services; certbot webroot expansion remains a timer-driven shell utility.",
        },
        MaintenanceHelperOwnership {
            script_path: "packages/system/af-tune",
            owner: MaintenanceOwnerCrate::AfHost,
            rust_replacement_or_entry: "af_host::maintenance::{compute_sysctl_network_tuning, apply_network_tuning} + af maintenance tune",
            destructive_or_privileged: true,
            rationale: "Pure-Rust sysctl network tuning configuration generator and atomic writer with dry-run support.",
        },
        MaintenanceHelperOwnership {
            script_path: "packages/system/af-sentinel.py",
            owner: MaintenanceOwnerCrate::AfHost,
            rust_replacement_or_entry: "af_host::maintenance::sentinel_scan_auth_log + af maintenance sentinel",
            destructive_or_privileged: false,
            rationale: "Scans auth.log for brute-force password failures and invalid users, aggregating offending IP counts.",
        },
        MaintenanceHelperOwnership {
            script_path: "packages/system/clean_log",
            owner: MaintenanceOwnerCrate::AfHost,
            rust_replacement_or_entry: "af_host::maintenance::clean_system_logs + af maintenance clean-logs",
            destructive_or_privileged: true,
            rationale: "Safely truncates oversized .log files under /var/log and /srv/aetherflow/lock without following symlinks.",
        },
        MaintenanceHelperOwnership {
            script_path: "packages/system/showspace",
            owner: MaintenanceOwnerCrate::AfHost,
            rust_replacement_or_entry: "af_host::maintenance::inspect_home_disk_space + af maintenance showspace",
            destructive_or_privileged: false,
            rationale: "Pure-Rust directory disk usage calculator and human-formatted report generator for /home/<user> entries.",
        },
    ]
}

#[cfg(test)]
mod p3_backup_tests {
    use super::*;
    use crate::restore::{
        execute_staged_restore, NoopQuiescenceController, RestoreExecutionOptions,
    };

    #[test]
    fn default_host_targets_preserve_master_creds_and_oidc_rsa_pem_with_0600_mode() {
        let tmp_root =
            std::env::temp_dir().join(format!("af-host-p3-creds-oidc-{}", uuid::Uuid::new_v4()));
        let host_root = tmp_root.join("host");
        let var_lib = host_root.join("var/lib/aetherflow");
        let etc_af = host_root.join("etc/aetherflow");
        fs::create_dir_all(&var_lib).unwrap();
        fs::create_dir_all(&etc_af).unwrap();

        let db_path = var_lib.join("aetherflow.sqlite");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA user_version = 14;
                 CREATE TABLE settings (id INTEGER PRIMARY KEY, domain TEXT NOT NULL);
                 INSERT INTO settings (id, domain) VALUES (1, 'aether.local');",
            )
            .unwrap();
        }
        fs::write(etc_af.join("aetherflow.env"), b"PORT=8080\n").unwrap();

        let targets = default_host_targets_for_root(&host_root, &host_root.join("home/aetherflow"));
        let creds_spec = targets
            .iter()
            .find(|t| t.archive_relative_path == "var/lib/aetherflow/.master.creds")
            .expect(".master.creds target must be present");
        assert!(!creds_spec.required);
        assert_eq!(creds_spec.source_path, var_lib.join(".master.creds"));

        let oidc_spec = targets
            .iter()
            .find(|t| t.archive_relative_path == "var/lib/aetherflow/oidc_rsa.pem")
            .expect("oidc_rsa.pem target must be present");
        assert!(!oidc_spec.required);
        assert_eq!(oidc_spec.source_path, var_lib.join("oidc_rsa.pem"));

        // 1. Optional when missing: archive backup succeeds cleanly without .master.creds or oidc_rsa.pem
        let cfg = HostBackupConfig::for_isolated_root(&host_root, "v4.0.0");
        let receipt_without = create_host_archive_backup(&cfg, Some("2026-11-20-missing")).unwrap();
        assert!(!receipt_without
            .manifest
            .entries
            .iter()
            .any(|e| e.relative_path == "var/lib/aetherflow/.master.creds"));
        assert!(!receipt_without
            .manifest
            .entries
            .iter()
            .any(|e| e.relative_path == "var/lib/aetherflow/oidc_rsa.pem"));

        // 2. When present on disk (even if initially 0644), archive records 0600 and staged restore preserves 0600
        let creds_payload = b"af-admin:super-secret-master-pw\n";
        let oidc_payload = b"-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC...\n-----END PRIVATE KEY-----\n";
        fs::write(var_lib.join(".master.creds"), creds_payload).unwrap();
        fs::write(var_lib.join("oidc_rsa.pem"), oidc_payload).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                var_lib.join(".master.creds"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            fs::set_permissions(
                var_lib.join("oidc_rsa.pem"),
                fs::Permissions::from_mode(0o640),
            )
            .unwrap();
        }

        let receipt_with = create_host_archive_backup(&cfg, Some("2026-11-20-present")).unwrap();
        let creds_entry = receipt_with
            .manifest
            .entries
            .iter()
            .find(|e| e.relative_path == "var/lib/aetherflow/.master.creds")
            .expect(".master.creds manifest entry");
        let oidc_entry = receipt_with
            .manifest
            .entries
            .iter()
            .find(|e| e.relative_path == "var/lib/aetherflow/oidc_rsa.pem")
            .expect("oidc_rsa.pem manifest entry");
        assert_eq!(creds_entry.unix_mode, Some(0o600));
        assert_eq!(oidc_entry.unix_mode, Some(0o600));

        let stage_root = tmp_root.join("restore-stage");
        fs::create_dir_all(&stage_root).unwrap();
        let archive_filename = receipt_with
            .primary_artifact_path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        let exec_opts = RestoreExecutionOptions {
            host_app_version: "v4.0.0".to_string(),
            allow_overwrite: true,
            confirm_destructive_restore: true,
            ..Default::default()
        };
        let report = execute_staged_restore(
            &cfg.backup_dir,
            archive_filename,
            &stage_root,
            &exec_opts,
            &NoopQuiescenceController,
        )
        .unwrap();
        assert!(report
            .restored_files
            .contains(&stage_root.join("var/lib/aetherflow/.master.creds")));
        assert!(report
            .restored_files
            .contains(&stage_root.join("var/lib/aetherflow/oidc_rsa.pem")));
        assert_eq!(
            fs::read(stage_root.join("var/lib/aetherflow/.master.creds")).unwrap(),
            creds_payload
        );
        assert_eq!(
            fs::read(stage_root.join("var/lib/aetherflow/oidc_rsa.pem")).unwrap(),
            oidc_payload
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let creds_mode = fs::metadata(stage_root.join("var/lib/aetherflow/.master.creds"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let oidc_mode = fs::metadata(stage_root.join("var/lib/aetherflow/oidc_rsa.pem"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(creds_mode, 0o600);
            assert_eq!(oidc_mode, 0o600);
        }

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn maintenance_helper_ownership_registry_matches_scripts_on_disk() {
        let registry = maintenance_helper_ownership_registry();
        assert!(!registry.is_empty());
        assert!(
            !registry
                .iter()
                .any(|entry| entry.script_path == "packages/system/af-heal"),
            "retired packages/system/af-heal script must not remain in ownership registry"
        );
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        for entry in registry {
            let full_path = repo_root.join(entry.script_path);
            assert!(
                full_path.is_file(),
                "registered maintenance helper {} does not exist on disk at {}",
                entry.script_path,
                full_path.display()
            );
        }
    }

    #[cfg(target_os = "linux")]
    fn pid_holds_proc_posix_lock(pid: u32, dev: u64, ino: u64, byte_offset: u64) -> bool {
        let Ok(locks_txt) = fs::read_to_string("/proc/locks") else {
            return false;
        };
        let pid_str = pid.to_string();
        let dev_ino = format!("{:02x}:{:02x}:{}", libc::major(dev), libc::minor(dev), ino);
        let offset_str = byte_offset.to_string();
        locks_txt.lines().any(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            cols.len() >= 8
                && cols[1] == "POSIX"
                && cols[2] == "ADVISORY"
                && cols[4] == pid_str
                && cols[5] == dev_ino
                && cols[6] == offset_str
        })
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sqlite_snapshot_backup_preserves_caller_wal_posix_locks() {
        use crate::SnapshotMethod;
        use std::os::unix::fs::MetadataExt;

        if let Ok(child_db) = std::env::var("AF_HOST_TEST_CHILD_SQLITE_OPEN_CLOSE_PATH") {
            let marker = std::env::var("AF_HOST_TEST_CHILD_MARKER")
                .unwrap_or_else(|_| "child-default".to_string());
            let child_conn = rusqlite::Connection::open(&child_db).unwrap();
            child_conn
                .busy_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            let count: i64 = child_conn
                .query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
                .unwrap();
            assert!(count >= 1);
            child_conn
                .execute("INSERT INTO items (val) VALUES (?1)", [marker])
                .unwrap();
            return;
        }

        let tmp_root =
            std::env::temp_dir().join(format!("af-host-wal-lock-{}", uuid::Uuid::new_v4()));
        let host_root = tmp_root.join("host");
        let var_lib = host_root.join("var/lib/aetherflow");
        fs::create_dir_all(&var_lib).unwrap();

        let db_path = var_lib.join("aetherflow.sqlite");
        let wal_path = var_lib.join("aetherflow.sqlite-wal");
        let shm_path = var_lib.join("aetherflow.sqlite-shm");

        let live_conn = rusqlite::Connection::open(&db_path).unwrap();
        live_conn
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = NORMAL;
                 PRAGMA user_version = 42;
                 CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT NOT NULL);
                 INSERT INTO items (val) VALUES ('parent-init');",
            )
            .unwrap();

        let shm_meta0 = fs::symlink_metadata(&shm_path).unwrap();
        let wal_meta0 = fs::symlink_metadata(&wal_path).unwrap();
        let pid = std::process::id();
        assert!(
            pid_holds_proc_posix_lock(pid, shm_meta0.dev(), shm_meta0.ino(), 128),
            "expected active byte-128 POSIX SHM lock before create_sqlite_snapshot_backup"
        );

        let run_child = |marker: &str| {
            let exe = std::env::current_exe().unwrap();
            let status = std::process::Command::new(exe)
                .args([
                    "--exact",
                    "backup::p3_backup_tests::sqlite_snapshot_backup_preserves_caller_wal_posix_locks",
                    "--nocapture",
                ])
                .env("AF_HOST_TEST_CHILD_SQLITE_OPEN_CLOSE_PATH", &db_path)
                .env("AF_HOST_TEST_CHILD_MARKER", marker)
                .status()
                .unwrap();
            assert!(
                status.success(),
                "child open/close process failed for {marker}"
            );
        };

        let mut cfg = HostBackupConfig::for_isolated_root(&host_root, "v4.0.0");
        cfg.snapshot_options.method = SnapshotMethod::VacuumInto;
        create_sqlite_snapshot_backup(&cfg, Some("2026-12-07-vacuum")).unwrap();
        assert!(
            pid_holds_proc_posix_lock(pid, shm_meta0.dev(), shm_meta0.ino(), 128),
            "byte-128 POSIX SHM lock was stripped by VacuumInto snapshot backup"
        );
        run_child("child-after-vacuum");
        let shm_meta1 = fs::symlink_metadata(&shm_path).unwrap();
        let wal_meta1 = fs::symlink_metadata(&wal_path).unwrap();
        assert_eq!(
            (shm_meta1.dev(), shm_meta1.ino()),
            (shm_meta0.dev(), shm_meta0.ino())
        );
        assert_eq!(
            (wal_meta1.dev(), wal_meta1.ino()),
            (wal_meta0.dev(), wal_meta0.ino())
        );
        live_conn
            .execute("INSERT INTO items (val) VALUES ('parent-after-vacuum')", [])
            .unwrap();

        cfg.snapshot_options.method = SnapshotMethod::OnlineBackupApi;
        create_sqlite_snapshot_backup(&cfg, Some("2026-12-07-online")).unwrap();
        assert!(
            pid_holds_proc_posix_lock(pid, shm_meta0.dev(), shm_meta0.ino(), 128),
            "byte-128 POSIX SHM lock was stripped by OnlineBackupApi snapshot backup"
        );
        run_child("child-after-online");
        let shm_meta2 = fs::symlink_metadata(&shm_path).unwrap();
        let wal_meta2 = fs::symlink_metadata(&wal_path).unwrap();
        assert_eq!(
            (shm_meta2.dev(), shm_meta2.ino()),
            (shm_meta0.dev(), shm_meta0.ino())
        );
        assert_eq!(
            (wal_meta2.dev(), wal_meta2.ino()),
            (wal_meta0.dev(), wal_meta0.ino())
        );
        live_conn
            .execute("INSERT INTO items (val) VALUES ('parent-after-online')", [])
            .unwrap();

        let count: i64 = live_conn
            .query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 5);
        drop(live_conn);
        let _ = fs::remove_dir_all(&tmp_root);
    }
}
