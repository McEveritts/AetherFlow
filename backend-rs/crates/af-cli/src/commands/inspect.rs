//! Read-only host health and state inspection command (`af inspect`).
//!
//! Designed for both human operators and FlowAI automation:
//! - Bounded, typed sections (`host`, `services`, `packages`, `cluster`, `actions`, `flowai`, `backups`)
//! - Per-section partial degradation (never fails the entire command on runner EACCES or missing DB)
//! - Symlink-safe `--root` enforcement before touching SQLite
//! - Zero raw journal dumps, zero untrusted free-text `reason`/`execution_log`/`last_error`/audit `detail`,
//!   and zero secret decryption (API keys checked strictly for non-empty / `enc:v1:` payload presence).

use super::backup::{resolve_backup_config, resolve_runtime_host_version};
use super::cluster::{is_wg_peer_owned, public_link_state, table_exists};
use super::package::discover_package_list_entries;
use super::release::load_release_config;
use crate::cli::{validate_service_request, GlobalOptions, InspectCliCommand, InspectSectionName};
use crate::client::RunnerClientTransport;
use crate::error::{CliError, CliResponseEnvelope, CliResult};
use crate::provision::{
    ensure_no_symlink_ancestors, is_canonical_step, ProvisionPaths, ProvisionStateStore,
    PROVISION_STATE_VERSION,
};
use crate::redact::{redact_optional, redact_text};
use af_db::peers::list_peer_links;
use af_host::{list_backup_inventory, BackupManifest};
use af_release::ReleaseEngine;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Schema version for [`HostInspectReport`].
pub const INSPECT_SCHEMA_VERSION: u32 = 1;

/// Maximum number of pending actions included in `actions.data.pending_items`.
pub const INSPECT_PENDING_ACTIONS_CAP: usize = 50;

/// Active required core bare-metal systemd units probed by the `services` section.
/// Note: legacy `aetherflow-frontend.service` is intentionally disabled on v4 installs
/// (the WASM dashboard is served by `aetherflow-api`) and is excluded so current hosts
/// do not report false `degraded` status.
pub const CORE_SERVICE_UNITS: &[&str] = &["aetherflow-api", "aetherflow-runner", "apache2"];

const MAX_SERVICE_STATUS_SUMMARY_CHARS: usize = 160;
const MAX_BACKUP_MANIFEST_BYTES: u64 = 256 * 1024;

const WAL_NOTE_DRY_RUN: &str = "Dry-run mode did not open SQLite or create -shm/-wal sidecar files; live read-only SQLite inspection of a WAL-mode database may create or update -shm/-wal sidecar files.";
const WAL_NOTE_LIVE_DB: &str = "Read-only SQLite inspection opens the database with SQLITE_OPEN_READ_ONLY; on a WAL-mode database, SQLite may create or update -shm/-wal sidecar files.";
const WAL_NOTE_NO_DB_SECTIONS: &str = "No SQLite-backed sections were requested; SQLite was not opened and no -shm/-wal sidecar files were created.";

/// Per-section availability status for [`InspectSection`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionStatus {
    Ok,
    Degraded,
    Unavailable,
    Skipped,
}

impl SectionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            SectionStatus::Ok => "ok",
            SectionStatus::Degraded => "degraded",
            SectionStatus::Unavailable => "unavailable",
            SectionStatus::Skipped => "skipped",
        }
    }
}

/// Typed wrapper enabling independent per-section partial degradation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectSection<T> {
    pub status: SectionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
}

impl<T> InspectSection<T> {
    pub fn ok(data: T) -> Self {
        Self {
            status: SectionStatus::Ok,
            reason: None,
            data: Some(data),
        }
    }

    pub fn degraded(reason: impl Into<String>, data: T) -> Self {
        Self {
            status: SectionStatus::Degraded,
            reason: Some(redact_text(&reason.into())),
            data: Some(data),
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            status: SectionStatus::Unavailable,
            reason: Some(redact_text(&reason.into())),
            data: None,
        }
    }

    #[allow(dead_code)]
    pub fn skipped(reason: impl Into<String>) -> Self {
        Self {
            status: SectionStatus::Skipped,
            reason: Some(redact_text(&reason.into())),
            data: None,
        }
    }
}

/// Aggregate section counts included at the top level of [`HostInspectReport`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectSummary {
    pub sections_requested: usize,
    pub ok: usize,
    pub degraded: usize,
    pub unavailable: usize,
    pub skipped: usize,
}

impl InspectSummary {
    fn record(&mut self, status: SectionStatus) {
        self.sections_requested += 1;
        match status {
            SectionStatus::Ok => self.ok += 1,
            SectionStatus::Degraded => self.degraded += 1,
            SectionStatus::Unavailable => self.unavailable += 1,
            SectionStatus::Skipped => self.skipped += 1,
        }
    }
}

/// Host platform, runner connectivity, release slot, and provisioning state summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSectionData {
    pub cli_version: String,
    pub os: String,
    pub arch: String,
    pub runner_healthy: bool,
    pub runner_socket: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_release: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provision_state_version: Option<u32>,
    pub provision_completed_steps: Vec<String>,
}

/// Concise single-line status for one core systemd unit (no raw journal dumps).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceUnitStatus {
    pub name: String,
    pub active: bool,
    pub status_summary: String,
}

/// Core systemd unit health snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicesSectionData {
    pub units: Vec<ServiceUnitStatus>,
}

/// Package catalog and lockfile receipt summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackagesSectionData {
    pub catalog_count: usize,
    pub installed_count: usize,
    pub installed_ids: Vec<String>,
    pub retained_receipt_count: usize,
    pub legacy_receipt_count: usize,
}

/// Redacted, minimal peer link status (omits `last_error`, audit `detail`, tokens, and keys).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectPeerLinkSummary {
    pub id: String,
    pub name: String,
    pub state: String,
    pub internal_state: String,
    pub wg_peer_owned: bool,
    pub rtt_ms: Option<f64>,
    pub consecutive_failures: i64,
}

/// Minimal WireGuard `afpeer0` interface status (omits raw keys/endpoints).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectWireGuardSummary {
    pub available: bool,
    pub interface: String,
    pub interface_state: String,
    pub service_state: String,
    pub peer_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Peer Clustering state snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterSectionData {
    pub link_count: usize,
    pub links: Vec<InspectPeerLinkSummary>,
    pub wireguard: InspectWireGuardSummary,
}

/// Minimal pending approval-gate item (explicitly omits untrusted `reason` and `execution_log`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectPendingActionItem {
    pub id: i64,
    pub classification: String,
    pub source: String,
    pub action: String,
    pub status: String,
    pub created_at: String,
}

/// Pending approval-gate summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionsSectionData {
    pub total_pending: i64,
    pub cap: usize,
    pub by_status: BTreeMap<String, i64>,
    pub pending_by_source: BTreeMap<String, i64>,
    pub pending_items: Vec<InspectPendingActionItem>,
}

/// FlowAI CLI provider flags from `settings` (`id = 1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowAiCliProvidersData {
    pub claude_cli_enabled: bool,
    pub codex_cli_enabled: bool,
    pub gemini_acp_enabled: bool,
    pub gemini_acp_agent: String,
}

/// Presence-only API key indicators (never loads `AES_MASTER_KEY` or decrypts values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowAiApiKeysConfigured {
    pub gemini: bool,
    pub openai: bool,
    pub anthropic: bool,
}

/// FlowAI provider/model configuration summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowAiSectionData {
    pub ai_provider: String,
    pub ai_model: String,
    pub local_provider: String,
    pub local_model: String,
    pub cli_providers: FlowAiCliProvidersData,
    pub api_keys_configured: FlowAiApiKeysConfigured,
}

/// Latest backup artifact summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectBackupLatest {
    pub filename: String,
    pub created_at: String,
    pub kind: String,
    pub size_bytes: u64,
}

/// Backup inventory summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupsSectionData {
    pub backup_dir: PathBuf,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest: Option<InspectBackupLatest>,
}

/// Top-level structured report emitted by `af inspect`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostInspectReport {
    pub schema_version: u32,
    pub summary: InspectSummary,
    pub wal_sidecar_note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<InspectSection<HostSectionData>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub services: Option<InspectSection<ServicesSectionData>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packages: Option<InspectSection<PackagesSectionData>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cluster: Option<InspectSection<ClusterSectionData>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actions: Option<InspectSection<ActionsSectionData>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flowai: Option<InspectSection<FlowAiSectionData>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backups: Option<InspectSection<BackupsSectionData>>,
}

struct ValidatedInspectDb {
    path: PathBuf,
    isolated_root: Option<PathBuf>,
    access_denied_reason: Option<String>,
}

struct RunnerHealthProbe {
    healthy: bool,
    error: Option<String>,
}

pub(crate) fn execute_inspect_command(
    global: &GlobalOptions,
    cmd: &InspectCliCommand,
    transport: &dyn RunnerClientTransport,
) -> CliResult<CliResponseEnvelope> {
    let sections: Vec<InspectSectionName> = if cmd.sections.is_empty() {
        InspectSectionName::ALL.to_vec()
    } else {
        cmd.sections.clone()
    };

    let wants = |sec: InspectSectionName| sections.contains(&sec);
    let needs_db = wants(InspectSectionName::Cluster)
        || wants(InspectSectionName::Actions)
        || wants(InspectSectionName::FlowAi);

    let validated_db = if global.dry_run || cmd.db_path.is_some() || needs_db {
        Some(resolve_and_validate_inspect_db_path(
            global,
            cmd.db_path.as_deref(),
        )?)
    } else {
        None
    };

    if global.dry_run {
        let db_path = validated_db
            .as_ref()
            .expect("dry-run always resolves DB path")
            .path
            .clone();
        let section_names: Vec<&'static str> = sections.iter().map(|s| s.as_str()).collect();
        let summary_line = format!(
            "[DRY-RUN] Would inspect {} section(s) ({}) using db {} and runner socket {}",
            section_names.len(),
            section_names.join(", "),
            db_path.display(),
            global.socket_path.display()
        );
        let msg = if global.json {
            summary_line
        } else {
            format!("{summary_line}\nWAL Note: {WAL_NOTE_DRY_RUN}")
        };
        let mut payload = json!({
            "dry_run": true,
            "schema_version": INSPECT_SCHEMA_VERSION,
            "sections": section_names,
            "db_path": db_path,
            "socket_path": global.socket_path,
            "wal_sidecar_note": WAL_NOTE_DRY_RUN,
        });
        if let Some(ref root) = global.root {
            payload["root"] = json!(root);
        }
        return Ok(CliResponseEnvelope::success(
            "inspect",
            "inspect",
            msg,
            Some(payload),
        ));
    }

    // Open SQLite strictly read-only at most once if any DB-backed section is requested.
    let db_conn: Option<Result<Connection, String>> = if needs_db {
        let validated = validated_db
            .as_ref()
            .expect("needs_db always resolves DB path");
        Some(open_inspect_readonly_db(validated)?)
    } else {
        None
    };

    // Probe runner health once if `host` is requested, and share failure state with `services`/`cluster`.
    let runner_probe = if wants(InspectSectionName::Host) {
        Some(probe_runner_health(transport))
    } else {
        None
    };

    let mut summary = InspectSummary::default();

    let host = if wants(InspectSectionName::Host) {
        let sec = inspect_host_section(
            global,
            runner_probe
                .as_ref()
                .expect("runner_probe computed for host section"),
        );
        summary.record(sec.status);
        Some(sec)
    } else {
        None
    };

    let services = if wants(InspectSectionName::Services) {
        let sec = inspect_services_section(global, transport, runner_probe.as_ref());
        summary.record(sec.status);
        Some(sec)
    } else {
        None
    };

    let packages = if wants(InspectSectionName::Packages) {
        let sec = inspect_packages_section(global);
        summary.record(sec.status);
        Some(sec)
    } else {
        None
    };

    let cluster = if wants(InspectSectionName::Cluster) {
        let sec = inspect_cluster_section(
            db_conn
                .as_ref()
                .expect("db_conn computed when cluster requested"),
            transport,
            runner_probe.as_ref(),
        );
        summary.record(sec.status);
        Some(sec)
    } else {
        None
    };

    let actions = if wants(InspectSectionName::Actions) {
        let sec = inspect_actions_section(
            db_conn
                .as_ref()
                .expect("db_conn computed when actions requested"),
        );
        summary.record(sec.status);
        Some(sec)
    } else {
        None
    };

    let flowai = if wants(InspectSectionName::FlowAi) {
        let sec = inspect_flowai_section(
            db_conn
                .as_ref()
                .expect("db_conn computed when flowai requested"),
        );
        summary.record(sec.status);
        Some(sec)
    } else {
        None
    };

    let backups = if wants(InspectSectionName::Backups) {
        let sec = inspect_backups_section(global);
        summary.record(sec.status);
        Some(sec)
    } else {
        None
    };

    let wal_sidecar_note = if needs_db {
        WAL_NOTE_LIVE_DB.to_string()
    } else {
        WAL_NOTE_NO_DB_SECTIONS.to_string()
    };

    let report = HostInspectReport {
        schema_version: INSPECT_SCHEMA_VERSION,
        summary,
        wal_sidecar_note,
        host,
        services,
        packages,
        cluster,
        actions,
        flowai,
        backups,
    };

    let message = if global.json {
        format_inspect_summary_line(&report.summary)
    } else {
        render_inspect_report_human(&report)
    };

    let data = serde_json::to_value(&report)
        .map_err(|err| CliError::Execution(format!("failed serializing inspect report: {err}")))?;

    Ok(CliResponseEnvelope::success(
        "inspect",
        "inspect",
        message,
        Some(data),
    ))
}

/// Validates `--db` / resolved DB path against `--root` (when active) using BOTH
/// `af_models::validate_path_within_isolated_root` AND `ensure_no_symlink_ancestors`
/// AND an explicit `fs::symlink_metadata` check rejecting any symlinked DB file itself.
fn resolve_and_validate_inspect_db_path(
    global: &GlobalOptions,
    explicit_db: Option<&Path>,
) -> CliResult<ValidatedInspectDb> {
    let isolated_root =
        af_models::try_resolve_isolated_root_with_env(global.root.as_deref(), |key| {
            std::env::var(key).ok()
        })
        .map_err(CliError::Validation)?;

    let resolved = if let Some(explicit) = explicit_db {
        if explicit.as_os_str().is_empty() || explicit.to_string_lossy().trim().is_empty() {
            return Err(CliError::Validation(
                "--db path must not be empty".to_string(),
            ));
        }
        if let Some(ref root) = isolated_root {
            af_models::validate_path_within_isolated_root(explicit, root, "--db")
                .map_err(CliError::Validation)?
        } else {
            explicit.to_path_buf()
        }
    } else {
        let candidate = af_models::try_resolve_active_db_path_from_env(
            global.root.as_deref(),
            "/var/lib/aetherflow/aetherflow.sqlite",
        )
        .map_err(CliError::Validation)?;
        if let Some(ref root) = isolated_root {
            af_models::validate_path_within_isolated_root(&candidate, root, "--db")
                .map_err(CliError::Validation)?
        } else {
            candidate
        }
    };

    let mut access_denied_reason = None;
    if isolated_root.is_some() {
        access_denied_reason = enforce_isolated_db_no_symlinks(&resolved)?;
    }

    Ok(ValidatedInspectDb {
        path: resolved,
        isolated_root,
        access_denied_reason,
    })
}

/// Enforces `ensure_no_symlink_ancestors` and an explicit leaf `fs::symlink_metadata` check.
/// Returns:
/// - `Err(CliError)` (exit code `2`) if any ancestor or the leaf DB file is a symlink or invalid path.
/// - `Ok(Some(reason))` if a directory/file permission error (`EACCES`) prevented inspection.
/// - `Ok(None)` if the path is clean (even if the DB file does not yet exist).
fn enforce_isolated_db_no_symlinks(path: &Path) -> CliResult<Option<String>> {
    match ensure_no_symlink_ancestors(path, "inspect SQLite database") {
        Ok(()) => {}
        Err(CliError::Backup(af_host::HostBackupError::Io { ref source, .. }))
            if source.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            return Ok(Some(format!(
                "permission denied accessing SQLite database ancestor for '{}': {}",
                path.display(),
                source
            )));
        }
        Err(err) => return Err(err),
    }

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(CliError::Validation(format!(
                    "SQLite database path must not be a symbolic link: {}",
                    path.display()
                )));
            }
            Ok(None)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => Ok(Some(format!(
            "permission denied inspecting SQLite database '{}': {}",
            path.display(),
            err
        ))),
        Err(err) => Ok(Some(format!(
            "failed inspecting SQLite database '{}': {}",
            path.display(),
            err
        ))),
    }
}

/// Opens the validated SQLite database strictly read-only.
///
/// Security/symlink violations return `Err(CliError)` (exit code `2`).
/// Missing or unreadable databases return `Ok(Err(reason))` so DB-backed sections degrade cleanly.
fn open_inspect_readonly_db(
    validated: &ValidatedInspectDb,
) -> CliResult<Result<Connection, String>> {
    if let Some(ref reason) = validated.access_denied_reason {
        return Ok(Err(reason.clone()));
    }

    let db_path = &validated.path;
    if validated.isolated_root.is_some() {
        if let Some(reason) = enforce_isolated_db_no_symlinks(db_path)? {
            return Ok(Err(reason));
        }
        match fs::symlink_metadata(db_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CliError::Validation(format!(
                        "SQLite database path must not be a symbolic link: {}",
                        db_path.display()
                    )));
                }
                if !meta.is_file() {
                    return Ok(Err(format!(
                        "SQLite database path is not a regular file: {}",
                        db_path.display()
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Err(format!(
                    "SQLite database not found at {}",
                    db_path.display()
                )));
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Ok(Err(format!(
                    "permission denied accessing SQLite database at {} (run as root or as the aetherflow user): {}",
                    db_path.display(),
                    err
                )));
            }
            Err(err) => {
                return Ok(Err(format!(
                    "failed to inspect SQLite database at {}: {}",
                    db_path.display(),
                    err
                )));
            }
        }
    } else {
        match fs::metadata(db_path) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Ok(Err(format!(
                        "SQLite database path is not a regular file: {}",
                        db_path.display()
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Err(format!(
                    "SQLite database not found at {}",
                    db_path.display()
                )));
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Ok(Err(format!(
                    "permission denied accessing SQLite database at {} (run as root or as the aetherflow user): {}",
                    db_path.display(),
                    err
                )));
            }
            Err(err) => {
                return Ok(Err(format!(
                    "failed to inspect SQLite database at {}: {}",
                    db_path.display(),
                    err
                )));
            }
        }
    }

    match Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    ) {
        Ok(conn) => {
            let _ = conn.busy_timeout(Duration::from_secs(3));
            Ok(Ok(conn))
        }
        Err(err) => {
            if let Err(io_err) = fs::File::open(db_path) {
                if io_err.kind() == std::io::ErrorKind::PermissionDenied {
                    return Ok(Err(format!(
                        "permission denied opening SQLite database '{}' (run as root or as the aetherflow user): {}",
                        db_path.display(),
                        io_err
                    )));
                }
            }
            Ok(Err(format!(
                "failed to open SQLite database '{}' read-only: {}",
                db_path.display(),
                err
            )))
        }
    }
}

fn probe_runner_health(transport: &dyn RunnerClientTransport) -> RunnerHealthProbe {
    match transport.check_health() {
        Ok(resp) if resp.success => RunnerHealthProbe {
            healthy: true,
            error: None,
        },
        Ok(resp) => {
            let raw = if resp.error.trim().is_empty() {
                "runner health check reported failure".to_string()
            } else {
                resp.error.trim().to_string()
            };
            RunnerHealthProbe {
                healthy: false,
                error: Some(redact_text(&raw)),
            }
        }
        Err(err) => RunnerHealthProbe {
            healthy: false,
            error: Some(redact_text(&err.to_string())),
        },
    }
}

fn inspect_host_section(
    global: &GlobalOptions,
    runner_probe: &RunnerHealthProbe,
) -> InspectSection<HostSectionData> {
    let mut degraded_notes: Vec<String> = Vec::new();
    if !runner_probe.healthy {
        let err_detail = runner_probe
            .error
            .as_deref()
            .unwrap_or("runner health probe failed");
        degraded_notes.push(format!("runner unavailable: {err_detail}"));
    }

    let (release_channel, active_release) = match load_release_config(global, None, None) {
        Ok(cfg) => {
            let channel = Some(cfg.release_channel.as_str().to_string());
            let engine = ReleaseEngine::new_production(cfg);
            match engine.inspect_status() {
                Ok(status) => {
                    let active = status.current_version.clone().or_else(|| {
                        status
                            .current_release
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .map(|name| name.to_string_lossy().into_owned())
                    });
                    (channel, active)
                }
                Err(err) => {
                    degraded_notes.push(format!("release status unreadable: {err}"));
                    (channel, None)
                }
            }
        }
        Err(err) => {
            degraded_notes.push(format!("release config unreadable: {err}"));
            (None, None)
        }
    };

    let (provision_state_version, provision_completed_steps) = {
        let root = global.root.clone().unwrap_or_else(|| PathBuf::from("/"));
        match ProvisionPaths::for_root(root) {
            Ok(paths) => {
                let store = ProvisionStateStore::new(paths);
                match store.read_state() {
                    Ok((ver, raw_steps)) => {
                        let completed = if ver == Some(PROVISION_STATE_VERSION) {
                            raw_steps
                                .into_iter()
                                .filter(|step| is_canonical_step(step))
                                .collect()
                        } else {
                            Vec::new()
                        };
                        (ver, completed)
                    }
                    Err(err) => {
                        degraded_notes.push(format!("provisioning state unreadable: {err}"));
                        (None, Vec::new())
                    }
                }
            }
            Err(err) => {
                degraded_notes.push(format!("provisioning paths unavailable: {err}"));
                (None, Vec::new())
            }
        }
    };

    let data = HostSectionData {
        cli_version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        runner_healthy: runner_probe.healthy,
        runner_socket: global.socket_path.clone(),
        runner_error: runner_probe.error.clone(),
        release_channel,
        active_release,
        provision_state_version,
        provision_completed_steps,
    };

    if degraded_notes.is_empty() {
        InspectSection::ok(data)
    } else {
        InspectSection::degraded(degraded_notes.join("; "), data)
    }
}

fn is_runner_transport_failure(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("failed to connect")
        || lower.contains("connection refused")
        || lower.contains("permission denied")
        || lower.contains("eacces")
        || lower.contains("timed out")
        || lower.contains("no such file or directory")
        || lower.contains("runner offline")
        || lower.contains("unreachable")
        || lower.contains("handshake over runner socket")
        || lower.contains("runner socket request failed")
        || lower.contains("requires a linux/unix host")
        || lower.contains("not supported by this transport")
}

fn looks_like_journal_or_tree_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with("├─")
        || trimmed.starts_with("└─")
        || trimmed.starts_with("│")
        || trimmed.starts_with("CGroup:")
        || trimmed.starts_with("Process:")
        || trimmed.starts_with("Main PID:")
        || trimmed.starts_with("Tasks:")
        || trimmed.starts_with("Memory:")
        || trimmed.starts_with("CPU:")
    {
        return true;
    }
    // Common syslog/journal line prefix like "Dec 17 06:00:00 host unit[123]: ..."
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() >= 4 {
        let month_like = matches!(
            parts[0],
            "Jan"
                | "Feb"
                | "Mar"
                | "Apr"
                | "May"
                | "Jun"
                | "Jul"
                | "Aug"
                | "Sep"
                | "Oct"
                | "Nov"
                | "Dec"
        );
        let day_like = parts[1].parse::<u8>().is_ok();
        let time_like = parts[2].contains(':');
        if month_like && day_like && time_like {
            return true;
        }
    }
    false
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

fn collapse_single_line(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let redacted = redact_text(&collapsed);
    truncate_chars(&redacted, MAX_SERVICE_STATUS_SUMMARY_CHARS)
}

/// Extracts a concise, single-line, redacted systemd status summary without ever including
/// journal log lines or cgroup dumps.
fn extract_single_line_systemctl_summary(raw: &str, fallback: &str) -> String {
    // 1. Prefer the canonical `Active:` line from `systemctl status` output.
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("Active:")
            .or_else(|| trimmed.strip_prefix("active:"))
        {
            let cleaned = collapse_single_line(rest);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }

    // 2. Otherwise prefer a `Loaded:` or `could not be found` line.
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Loaded:")
            || trimmed.to_ascii_lowercase().contains("could not be found")
        {
            let cleaned = collapse_single_line(trimmed);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }

    // 3. Fallback to the first non-empty non-journal line.
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || looks_like_journal_or_tree_line(trimmed) {
            continue;
        }
        let cleaned = collapse_single_line(trimmed);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }

    fallback.to_string()
}

fn is_unit_summary_active(command_succeeded: bool, summary: &str) -> bool {
    if !command_succeeded {
        return false;
    }
    let lower = summary.to_ascii_lowercase();
    !(lower.starts_with("inactive")
        || lower.starts_with("failed")
        || lower.starts_with("dead")
        || lower.starts_with("deactivating")
        || lower.contains("could not be found"))
}

fn inspect_services_section(
    global: &GlobalOptions,
    transport: &dyn RunnerClientTransport,
    runner_probe: Option<&RunnerHealthProbe>,
) -> InspectSection<ServicesSectionData> {
    if let Some(probe) = runner_probe {
        if !probe.healthy {
            let reason = format!(
                "runner socket '{}' is unreachable or denied access: {} (ensure aetherflow-runner.service is running and caller has socket access)",
                global.socket_path.display(),
                probe.error.as_deref().unwrap_or("health check failed")
            );
            return InspectSection::unavailable(reason);
        }
    }

    let mut units = Vec::with_capacity(CORE_SERVICE_UNITS.len());
    let mut inactive_names = Vec::new();
    let mut transport_failures = Vec::new();

    for &unit in CORE_SERVICE_UNITS {
        let req = match validate_service_request(unit, "status") {
            Ok(req) => req,
            Err(err) => {
                units.push(ServiceUnitStatus {
                    name: unit.to_string(),
                    active: false,
                    status_summary: collapse_single_line(&err.to_string()),
                });
                inactive_names.push(unit);
                continue;
            }
        };

        match transport.execute_systemctl(&req) {
            Ok(resp) => {
                let raw = if resp.output.trim().is_empty() {
                    resp.error.as_str()
                } else {
                    resp.output.as_str()
                };
                let fallback = if resp.success { "active" } else { "inactive" };
                let summary = extract_single_line_systemctl_summary(raw, fallback);
                let active = is_unit_summary_active(resp.success, &summary);
                if !active {
                    inactive_names.push(unit);
                }
                units.push(ServiceUnitStatus {
                    name: unit.to_string(),
                    active,
                    status_summary: summary,
                });
            }
            Err(CliError::RunnerIpc { message, .. }) => {
                if is_runner_transport_failure(&message) {
                    transport_failures.push(message);
                    // Short-circuit if the very first probe indicates the runner socket is offline/EACCES.
                    if units.is_empty() {
                        let reason = format!(
                            "runner socket '{}' is unreachable or denied access: {} (ensure aetherflow-runner.service is running and caller has socket access)",
                            global.socket_path.display(),
                            transport_failures[0]
                        );
                        return InspectSection::unavailable(reason);
                    }
                    units.push(ServiceUnitStatus {
                        name: unit.to_string(),
                        active: false,
                        status_summary: "runner unavailable".to_string(),
                    });
                    inactive_names.push(unit);
                } else {
                    let summary = extract_single_line_systemctl_summary(&message, "inactive");
                    units.push(ServiceUnitStatus {
                        name: unit.to_string(),
                        active: false,
                        status_summary: summary,
                    });
                    inactive_names.push(unit);
                }
            }
            Err(err) => {
                let msg = err.to_string();
                transport_failures.push(msg.clone());
                units.push(ServiceUnitStatus {
                    name: unit.to_string(),
                    active: false,
                    status_summary: collapse_single_line(&msg),
                });
                inactive_names.push(unit);
            }
        }
    }

    if transport_failures.len() == CORE_SERVICE_UNITS.len() {
        let reason = format!(
            "runner socket '{}' is unreachable or denied access: {}",
            global.socket_path.display(),
            transport_failures[0]
        );
        return InspectSection::unavailable(reason);
    }

    let data = ServicesSectionData { units };
    if !transport_failures.is_empty() {
        InspectSection::degraded(
            format!(
                "{}/{} core unit probes encountered runner errors",
                transport_failures.len(),
                CORE_SERVICE_UNITS.len()
            ),
            data,
        )
    } else if !inactive_names.is_empty() {
        InspectSection::degraded(
            format!(
                "{}/{} core unit(s) inactive: {}",
                inactive_names.len(),
                CORE_SERVICE_UNITS.len(),
                inactive_names.join(", ")
            ),
            data,
        )
    } else {
        InspectSection::ok(data)
    }
}

fn inspect_packages_section(global: &GlobalOptions) -> InspectSection<PackagesSectionData> {
    match discover_package_list_entries(global, false) {
        Ok(entries) => {
            let catalog_count = entries.len();
            let mut installed_ids: Vec<String> = entries
                .iter()
                .filter(|entry| entry.installed)
                .map(|entry| entry.package_id.clone())
                .collect();
            installed_ids.sort();
            let installed_count = installed_ids.len();
            let retained_receipt_count = entries
                .iter()
                .filter(|entry| entry.retained_receipt_present)
                .count();
            let legacy_receipt_count = entries
                .iter()
                .filter(|entry| entry.legacy_receipt_present)
                .count();

            InspectSection::ok(PackagesSectionData {
                catalog_count,
                installed_count,
                installed_ids,
                retained_receipt_count,
                legacy_receipt_count,
            })
        }
        Err(err) => {
            InspectSection::unavailable(format!("package catalog/lockfile discovery failed: {err}"))
        }
    }
}

fn inspect_cluster_section(
    db_result: &Result<Connection, String>,
    transport: &dyn RunnerClientTransport,
    runner_probe: Option<&RunnerHealthProbe>,
) -> InspectSection<ClusterSectionData> {
    let conn = match db_result {
        Ok(conn) => conn,
        Err(reason) => return InspectSection::unavailable(reason.clone()),
    };

    let links: Vec<InspectPeerLinkSummary> = match table_exists(conn, "peer_links") {
        Ok(true) => match list_peer_links(conn) {
            Ok(rows) => rows
                .into_iter()
                .map(|link| {
                    let state = public_link_state(&link.state).to_string();
                    let wg_peer_owned = is_wg_peer_owned(&link.state);
                    InspectPeerLinkSummary {
                        id: link.id,
                        name: redact_text(&link.name),
                        state,
                        internal_state: link.state,
                        wg_peer_owned,
                        rtt_ms: link.rtt_ms,
                        consecutive_failures: link.consecutive_failures,
                    }
                })
                .collect(),
            Err(err) => {
                return InspectSection::unavailable(format!("failed querying peer_links: {err}"));
            }
        },
        Ok(false) => Vec::new(),
        Err(err) => {
            return InspectSection::unavailable(format!(
                "failed checking SQLite schema for peer_links: {err}"
            ));
        }
    };

    let wireguard = if let Some(probe) = runner_probe {
        if !probe.healthy {
            InspectWireGuardSummary {
                available: false,
                interface: "afpeer0".to_string(),
                interface_state: "unavailable".to_string(),
                service_state: "unknown".to_string(),
                peer_count: 0,
                error: Some(
                    probe
                        .error
                        .clone()
                        .unwrap_or_else(|| "runner socket unavailable".to_string()),
                ),
            }
        } else {
            query_wireguard_summary(transport)
        }
    } else {
        query_wireguard_summary(transport)
    };

    let wg_unavailable_reason = if !wireguard.available {
        Some(format!(
            "WireGuard afpeer0 status unavailable via runner: {}",
            wireguard.error.as_deref().unwrap_or("unknown runner error")
        ))
    } else {
        None
    };

    let data = ClusterSectionData {
        link_count: links.len(),
        links,
        wireguard,
    };

    if let Some(reason) = wg_unavailable_reason {
        InspectSection::degraded(reason, data)
    } else {
        InspectSection::ok(data)
    }
}

fn query_wireguard_summary(transport: &dyn RunnerClientTransport) -> InspectWireGuardSummary {
    match transport.query_peer_network_status() {
        Ok(status) => InspectWireGuardSummary {
            available: true,
            interface: status.interface,
            interface_state: status.state,
            service_state: status.service_state,
            peer_count: status.peers.len(),
            error: redact_optional(status.error.as_deref(), &[]),
        },
        Err(err) => InspectWireGuardSummary {
            available: false,
            interface: "afpeer0".to_string(),
            interface_state: "unavailable".to_string(),
            service_state: "unknown".to_string(),
            peer_count: 0,
            error: Some(redact_text(&err.to_string())),
        },
    }
}

fn inspect_actions_section(
    db_result: &Result<Connection, String>,
) -> InspectSection<ActionsSectionData> {
    let conn = match db_result {
        Ok(conn) => conn,
        Err(reason) => return InspectSection::unavailable(reason.clone()),
    };

    match table_exists(conn, "pending_actions") {
        Ok(false) => {
            return InspectSection::ok(ActionsSectionData {
                total_pending: 0,
                cap: INSPECT_PENDING_ACTIONS_CAP,
                by_status: BTreeMap::new(),
                pending_by_source: BTreeMap::new(),
                pending_items: Vec::new(),
            });
        }
        Err(err) => {
            return InspectSection::unavailable(format!(
                "failed checking SQLite schema for pending_actions: {err}"
            ));
        }
        Ok(true) => {}
    }

    let mut by_status: BTreeMap<String, i64> = BTreeMap::new();
    match conn.prepare("SELECT COALESCE(status, ''), COUNT(*) FROM pending_actions GROUP BY status")
    {
        Ok(mut stmt) => {
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            });
            match rows {
                Ok(iter) => {
                    for row in iter {
                        match row {
                            Ok((status, count)) => {
                                by_status.insert(redact_text(&status), count);
                            }
                            Err(err) => {
                                return InspectSection::unavailable(format!(
                                    "failed reading pending_actions status counts: {err}"
                                ));
                            }
                        }
                    }
                }
                Err(err) => {
                    return InspectSection::unavailable(format!(
                        "failed querying pending_actions status counts: {err}"
                    ));
                }
            }
        }
        Err(err) => {
            return InspectSection::unavailable(format!(
                "failed preparing pending_actions status query: {err}"
            ));
        }
    }

    let mut pending_by_source: BTreeMap<String, i64> = BTreeMap::new();
    match conn.prepare(
        "SELECT COALESCE(source, ''), COUNT(*) FROM pending_actions WHERE status = 'pending' GROUP BY source",
    ) {
        Ok(mut stmt) => {
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            });
            match rows {
                Ok(iter) => {
                    for row in iter {
                        match row {
                            Ok((source, count)) => {
                                pending_by_source.insert(redact_text(&source), count);
                            }
                            Err(err) => {
                                return InspectSection::unavailable(format!(
                                    "failed reading pending_actions source counts: {err}"
                                ));
                            }
                        }
                    }
                }
                Err(err) => {
                    return InspectSection::unavailable(format!(
                        "failed querying pending_actions source counts: {err}"
                    ));
                }
            }
        }
        Err(err) => {
            return InspectSection::unavailable(format!(
                "failed preparing pending_actions source query: {err}"
            ));
        }
    }

    // Explicitly select ONLY bounded metadata columns; never select untrusted `reason` or `execution_log`.
    let mut pending_items = Vec::new();
    match conn.prepare(
        "SELECT id, COALESCE(classification, ''), COALESCE(source, ''), COALESCE(action, ''), \
                COALESCE(status, ''), COALESCE(CAST(created_at AS TEXT), '') \
         FROM pending_actions \
         WHERE status = 'pending' \
         ORDER BY id DESC \
         LIMIT ?1",
    ) {
        Ok(mut stmt) => {
            let rows = stmt.query_map([INSPECT_PENDING_ACTIONS_CAP as i64], |row| {
                Ok(InspectPendingActionItem {
                    id: row.get(0)?,
                    classification: redact_text(&row.get::<_, String>(1)?),
                    source: redact_text(&row.get::<_, String>(2)?),
                    action: redact_text(&row.get::<_, String>(3)?),
                    status: redact_text(&row.get::<_, String>(4)?),
                    created_at: row.get(5)?,
                })
            });
            match rows {
                Ok(iter) => {
                    for row in iter {
                        match row {
                            Ok(item) => pending_items.push(item),
                            Err(err) => {
                                return InspectSection::unavailable(format!(
                                    "failed reading pending_actions item: {err}"
                                ));
                            }
                        }
                    }
                }
                Err(err) => {
                    return InspectSection::unavailable(format!(
                        "failed querying pending_actions items: {err}"
                    ));
                }
            }
        }
        Err(err) => {
            return InspectSection::unavailable(format!(
                "failed preparing pending_actions items query: {err}"
            ));
        }
    }

    let total_pending = by_status.get("pending").copied().unwrap_or(0);

    InspectSection::ok(ActionsSectionData {
        total_pending,
        cap: INSPECT_PENDING_ACTIONS_CAP,
        by_status,
        pending_by_source,
        pending_items,
    })
}

fn sqlite_value_as_bool(value: rusqlite::types::Value) -> bool {
    match value {
        rusqlite::types::Value::Integer(n) => n != 0,
        rusqlite::types::Value::Real(f) => f != 0.0,
        rusqlite::types::Value::Text(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        _ => false,
    }
}

fn settings_text_col_expr(cols: &HashSet<String>, col: &'static str) -> String {
    if cols.contains(col) {
        format!("COALESCE(CAST({col} AS TEXT), '')")
    } else {
        "''".to_string()
    }
}

fn settings_bool_col_expr(cols: &HashSet<String>, col: &'static str) -> String {
    if cols.contains(col) {
        format!("COALESCE({col}, 0)")
    } else {
        "0".to_string()
    }
}

/// Evaluates API key presence inside SQLite without ever loading `AES_MASTER_KEY`, decrypting
/// ciphertext, or returning raw key bytes into Rust memory.
fn settings_api_key_present_expr(cols: &HashSet<String>, col: &'static str) -> String {
    if cols.contains(col) {
        format!(
            "CASE \
               WHEN LENGTH(TRIM(COALESCE(CAST({col} AS TEXT), ''))) = 0 THEN 0 \
               WHEN TRIM(COALESCE(CAST({col} AS TEXT), '')) LIKE 'enc:v1:%' \
                 AND LENGTH(TRIM(SUBSTR(TRIM(COALESCE(CAST({col} AS TEXT), '')), 8))) = 0 THEN 0 \
               ELSE 1 \
             END"
        )
    } else {
        "0".to_string()
    }
}

fn inspect_flowai_section(
    db_result: &Result<Connection, String>,
) -> InspectSection<FlowAiSectionData> {
    let conn = match db_result {
        Ok(conn) => conn,
        Err(reason) => return InspectSection::unavailable(reason.clone()),
    };

    match table_exists(conn, "settings") {
        Ok(false) => {
            return InspectSection::unavailable("SQLite table 'settings' does not exist");
        }
        Err(err) => {
            return InspectSection::unavailable(format!(
                "failed checking SQLite schema for settings: {err}"
            ));
        }
        Ok(true) => {}
    }

    let mut cols: HashSet<String> = HashSet::new();
    match conn.prepare("PRAGMA table_info(settings)") {
        Ok(mut stmt) => {
            let rows = stmt.query_map([], |row| row.get::<_, String>(1));
            match rows {
                Ok(iter) => {
                    for row in iter {
                        match row {
                            Ok(col_name) => {
                                cols.insert(col_name.to_ascii_lowercase());
                            }
                            Err(err) => {
                                return InspectSection::unavailable(format!(
                                    "failed reading settings table_info: {err}"
                                ));
                            }
                        }
                    }
                }
                Err(err) => {
                    return InspectSection::unavailable(format!(
                        "failed querying settings table_info: {err}"
                    ));
                }
            }
        }
        Err(err) => {
            return InspectSection::unavailable(format!(
                "failed preparing settings table_info query: {err}"
            ));
        }
    }

    let where_clause = if cols.contains("id") {
        "WHERE id = 1"
    } else {
        "LIMIT 1"
    };

    let sql = format!(
        "SELECT {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM settings {}",
        settings_text_col_expr(&cols, "ai_provider"),
        settings_text_col_expr(&cols, "ai_model"),
        settings_text_col_expr(&cols, "local_provider"),
        settings_text_col_expr(&cols, "local_model"),
        settings_bool_col_expr(&cols, "claude_cli_enabled"),
        settings_bool_col_expr(&cols, "codex_cli_enabled"),
        settings_bool_col_expr(&cols, "gemini_acp_enabled"),
        settings_text_col_expr(&cols, "gemini_acp_agent"),
        settings_api_key_present_expr(&cols, "gemini_api_key"),
        settings_api_key_present_expr(&cols, "openai_api_key"),
        settings_api_key_present_expr(&cols, "anthropic_api_key"),
        where_clause
    );

    let row_opt = conn
        .query_row(&sql, [], |row| {
            let ai_provider: String = row.get(0)?;
            let ai_model: String = row.get(1)?;
            let local_provider: String = row.get(2)?;
            let local_model: String = row.get(3)?;
            let claude_cli_enabled = sqlite_value_as_bool(row.get(4)?);
            let codex_cli_enabled = sqlite_value_as_bool(row.get(5)?);
            let gemini_acp_enabled = sqlite_value_as_bool(row.get(6)?);
            let gemini_acp_agent: String = row.get(7)?;
            let gemini_key = sqlite_value_as_bool(row.get(8)?);
            let openai_key = sqlite_value_as_bool(row.get(9)?);
            let anthropic_key = sqlite_value_as_bool(row.get(10)?);

            Ok(FlowAiSectionData {
                ai_provider: redact_text(&ai_provider),
                ai_model: redact_text(&ai_model),
                local_provider: redact_text(&local_provider),
                local_model: redact_text(&local_model),
                cli_providers: FlowAiCliProvidersData {
                    claude_cli_enabled,
                    codex_cli_enabled,
                    gemini_acp_enabled,
                    gemini_acp_agent: redact_text(&gemini_acp_agent),
                },
                api_keys_configured: FlowAiApiKeysConfigured {
                    gemini: gemini_key,
                    openai: openai_key,
                    anthropic: anthropic_key,
                },
            })
        })
        .optional();

    match row_opt {
        Ok(Some(data)) => InspectSection::ok(data),
        Ok(None) => InspectSection::unavailable("settings row (id = 1) not found"),
        Err(err) => InspectSection::unavailable(format!("failed querying settings row: {err}")),
    }
}

fn infer_backup_kind(filename: &str) -> &'static str {
    if filename.ends_with(".tar.gz") {
        "archive"
    } else if filename.ends_with(".sqlite") {
        "sqlite"
    } else {
        "unknown"
    }
}

fn read_manifest_created_at_nofollow(backup_dir: &Path, filename: &str) -> Option<String> {
    use std::io::Read;

    let manifest_path = backup_dir.join(format!("{filename}.manifest.json"));
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(&manifest_path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BACKUP_MANIFEST_BYTES {
        return None;
    }
    let mut raw = String::new();
    let bytes_read = file
        .take(MAX_BACKUP_MANIFEST_BYTES + 1)
        .read_to_string(&mut raw)
        .ok()?;
    if (bytes_read as u64) > MAX_BACKUP_MANIFEST_BYTES {
        return None;
    }
    let manifest: BackupManifest = serde_json::from_str(&raw).ok()?;
    let created = manifest.created_at.trim();
    (!created.is_empty()).then(|| created.to_string())
}

fn inspect_backups_section(global: &GlobalOptions) -> InspectSection<BackupsSectionData> {
    let runtime_version = resolve_runtime_host_version(global.root.as_deref());
    let cfg = match resolve_backup_config(global, None, None, &runtime_version) {
        Ok(cfg) => cfg,
        Err(err) => {
            return InspectSection::unavailable(format!(
                "failed resolving backup directory: {err}"
            ));
        }
    };

    match list_backup_inventory(&cfg.backup_dir) {
        Ok(items) => {
            let count = items.len();
            let latest = items.first().map(|item| {
                let created_at = if item.manifest_present {
                    read_manifest_created_at_nofollow(&cfg.backup_dir, &item.filename)
                        .unwrap_or_else(|| item.modified_at.clone())
                } else {
                    item.modified_at.clone()
                };
                InspectBackupLatest {
                    filename: item.filename.clone(),
                    created_at,
                    kind: infer_backup_kind(&item.filename).to_string(),
                    size_bytes: item.size_bytes,
                }
            });
            InspectSection::ok(BackupsSectionData {
                backup_dir: cfg.backup_dir,
                count,
                latest,
            })
        }
        Err(err) => InspectSection::unavailable(format!(
            "failed inspecting backup inventory in '{}': {err}",
            cfg.backup_dir.display()
        )),
    }
}

fn format_inspect_summary_line(summary: &InspectSummary) -> String {
    let mut parts = vec![format!("{}/{} ok", summary.ok, summary.sections_requested)];
    if summary.degraded > 0 {
        parts.push(format!("{} degraded", summary.degraded));
    }
    if summary.unavailable > 0 {
        parts.push(format!("{} unavailable", summary.unavailable));
    }
    if summary.skipped > 0 {
        parts.push(format!("{} skipped", summary.skipped));
    }
    format!("Host inspection complete: {}", parts.join(", "))
}

fn render_inspect_report_human(report: &HostInspectReport) -> String {
    let mut lines = vec![format_inspect_summary_line(&report.summary)];

    if let Some(ref sec) = report.host {
        lines.push(format!("\n[host] status={}", sec.status.as_str()));
        if let Some(ref reason) = sec.reason {
            lines.push(format!("  reason: {reason}"));
        }
        if let Some(ref data) = sec.data {
            lines.push(format!(
                "  cli: af v{} ({}/{})",
                data.cli_version, data.os, data.arch
            ));
            lines.push(format!(
                "  runner: healthy={} (socket: {})",
                data.runner_healthy,
                data.runner_socket.display()
            ));
            if let Some(ref err) = data.runner_error {
                lines.push(format!("  runner_error: {err}"));
            }
            lines.push(format!(
                "  release: channel={}, active={}",
                data.release_channel.as_deref().unwrap_or("unknown"),
                data.active_release.as_deref().unwrap_or("none")
            ));
            lines.push(format!(
                "  provision: state_version={:?}, completed_steps={}",
                data.provision_state_version,
                data.provision_completed_steps.len()
            ));
        }
    }

    if let Some(ref sec) = report.services {
        lines.push(format!("\n[services] status={}", sec.status.as_str()));
        if let Some(ref reason) = sec.reason {
            lines.push(format!("  reason: {reason}"));
        }
        if let Some(ref data) = sec.data {
            for unit in &data.units {
                lines.push(format!(
                    "  {:<22} active={:<5} {}",
                    unit.name, unit.active, unit.status_summary
                ));
            }
        }
    }

    if let Some(ref sec) = report.packages {
        lines.push(format!("\n[packages] status={}", sec.status.as_str()));
        if let Some(ref reason) = sec.reason {
            lines.push(format!("  reason: {reason}"));
        }
        if let Some(ref data) = sec.data {
            lines.push(format!(
                "  installed={}/{} (retained={}, legacy={})",
                data.installed_count,
                data.catalog_count,
                data.retained_receipt_count,
                data.legacy_receipt_count
            ));
            if !data.installed_ids.is_empty() {
                lines.push(format!(
                    "  installed_ids: {}",
                    data.installed_ids.join(", ")
                ));
            }
        }
    }

    if let Some(ref sec) = report.cluster {
        lines.push(format!("\n[cluster] status={}", sec.status.as_str()));
        if let Some(ref reason) = sec.reason {
            lines.push(format!("  reason: {reason}"));
        }
        if let Some(ref data) = sec.data {
            lines.push(format!(
                "  links: {} | wireguard ({}): available={}, state={}, peers={}",
                data.link_count,
                data.wireguard.interface,
                data.wireguard.available,
                data.wireguard.interface_state,
                data.wireguard.peer_count
            ));
            for link in &data.links {
                lines.push(format!(
                    "  - {} ({}): state={} (internal={}, owned={}, failures={})",
                    link.name,
                    link.id,
                    link.state,
                    link.internal_state,
                    link.wg_peer_owned,
                    link.consecutive_failures
                ));
            }
        }
    }

    if let Some(ref sec) = report.actions {
        lines.push(format!("\n[actions] status={}", sec.status.as_str()));
        if let Some(ref reason) = sec.reason {
            lines.push(format!("  reason: {reason}"));
        }
        if let Some(ref data) = sec.data {
            lines.push(format!(
                "  pending={} (shown={}/{})",
                data.total_pending,
                data.pending_items.len(),
                data.cap
            ));
        }
    }

    if let Some(ref sec) = report.flowai {
        lines.push(format!("\n[flowai] status={}", sec.status.as_str()));
        if let Some(ref reason) = sec.reason {
            lines.push(format!("  reason: {reason}"));
        }
        if let Some(ref data) = sec.data {
            lines.push(format!(
                "  provider={} model={} | local={}/{}",
                if data.ai_provider.is_empty() {
                    "(unset)"
                } else {
                    data.ai_provider.as_str()
                },
                if data.ai_model.is_empty() {
                    "(unset)"
                } else {
                    data.ai_model.as_str()
                },
                if data.local_provider.is_empty() {
                    "(unset)"
                } else {
                    data.local_provider.as_str()
                },
                if data.local_model.is_empty() {
                    "(unset)"
                } else {
                    data.local_model.as_str()
                }
            ));
            lines.push(format!(
                "  cli_providers: claude={}, codex={}, gemini_acp={} (agent={})",
                data.cli_providers.claude_cli_enabled,
                data.cli_providers.codex_cli_enabled,
                data.cli_providers.gemini_acp_enabled,
                data.cli_providers.gemini_acp_agent
            ));
            lines.push(format!(
                "  api_keys_configured: gemini={}, openai={}, anthropic={}",
                data.api_keys_configured.gemini,
                data.api_keys_configured.openai,
                data.api_keys_configured.anthropic
            ));
        }
    }

    if let Some(ref sec) = report.backups {
        lines.push(format!("\n[backups] status={}", sec.status.as_str()));
        if let Some(ref reason) = sec.reason {
            lines.push(format!("  reason: {reason}"));
        }
        if let Some(ref data) = sec.data {
            lines.push(format!(
                "  backup_dir={} count={}",
                data.backup_dir.display(),
                data.count
            ));
            if let Some(ref latest) = data.latest {
                lines.push(format!(
                    "  latest: {} ({}, {} bytes, created={})",
                    latest.filename, latest.kind, latest.size_bytes, latest.created_at
                ));
            }
        }
    }

    lines.push(format!("\nWAL Note: {}", report.wal_sidecar_note));
    lines.join("\n")
}
