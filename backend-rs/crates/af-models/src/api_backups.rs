//! Bodies of `/admin/backup/*` and the backup schedule routes under
//! `/admin/ai/backup/*`.
//!
//! See [`crate::api_settings`] for how these types treat other releases.

use serde::{Deserialize, Serialize};

/// Dashboard, scheduled, and uploaded backups are all standalone SQLite snapshots.
pub const BACKUP_KIND_SQLITE_SNAPSHOT: &str = "sqlite-snapshot";

fn default_backup_kind() -> String {
    BACKUP_KIND_SQLITE_SNAPSHOT.to_string()
}

/// A backup in `GET /admin/backup/list`, which answers with a plain list of them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupFile {
    pub filename: String,
    pub size: i64,
    pub timestamp: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub checksum: String,
    /// AetherFlow version recorded in the backup manifest.
    pub app_version: Option<String>,
    #[serde(default = "default_backup_kind")]
    pub kind: String,
    /// Only artifacts that passed checksum and manifest verification are ever listed.
    pub verified: bool,
    /// When this server created the snapshot. `None` for an imported file, whose real
    /// creation time is unknown; `timestamp` then repeats the import time.
    pub created_at: Option<String>,
    /// When the file was uploaded here. `None` for snapshots this server created.
    pub imported_at: Option<String>,
}

/// `POST /admin/backup/run`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupRunResponse {
    pub message: String,
    pub filename: String,
    pub size: i64,
    pub checksum: String,
    pub timestamp: String,
}

/// `DELETE /admin/backup/{filename}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupDeleteResponse {
    pub message: String,
    pub filename: String,
}

/// `POST /admin/backup/download/{filename}`. The one-use ticket that authorizes
/// the download itself travels in an `HttpOnly` cookie, never in this body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupDownloadResponse {
    pub url: String,
}

/// `POST /admin/backup/upload/{filename}`, for each part of the file. The last
/// one has `complete` set and describes the assembled backup.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupUploadResponse {
    pub message: String,
    pub filename: String,
    pub upload_id: String,
    pub received: usize,
    pub total: usize,
    /// Percent of the parts received.
    pub progress: f64,
    pub complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}

/// When backups run by themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupScheduleMode {
    /// Never.
    Manual,
    /// Daily, in the quietest hour.
    Smart,
    /// A mode added by a newer server.
    #[serde(untagged)]
    Other(String),
}

impl BackupScheduleMode {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Manual => "manual",
            Self::Smart => "smart",
            Self::Other(mode) => mode,
        }
    }
}

impl From<String> for BackupScheduleMode {
    fn from(mode: String) -> Self {
        match mode.as_str() {
            "manual" => Self::Manual,
            "smart" => Self::Smart,
            _ => Self::Other(mode),
        }
    }
}

/// The quietest hour of the day, as the backup scheduler measured it. Every field
/// is required: a missing measurement must not read as zero.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OptimalBackupWindowAnalysis {
    pub hour: u32,
    pub optimal_hour: u32,
    pub confidence: f64,
    pub source: String,
    pub sample_count: usize,
    pub distinct_hours: usize,
    pub avg_cpu_pct: f64,
    pub avg_memory_pct: f64,
    pub combined_load_score: f64,
    pub reason: String,
}

/// `GET /admin/ai/backup/optimal-window`, and with a `message` the answer to
/// `POST /admin/ai/backup/schedule`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupSchedule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<BackupScheduleMode>,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optimal_window: Option<OptimalBackupWindowAnalysis>,
    /// Absent or empty when no backup is scheduled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_backup_at: Option<String>,
}

/// `POST /admin/ai/backup/schedule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetBackupScheduleRequest {
    pub mode: BackupScheduleMode,
}

/// How many backups the server keeps, and for how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRetention {
    pub max_backups: usize,
    pub max_age_days: i64,
}

/// The schedule as the overview reports it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BackupOverviewSchedule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<BackupScheduleMode>,
    pub optimal_window: Option<OptimalBackupWindowAnalysis>,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupTotals {
    pub count: usize,
    pub bytes: i64,
}

/// The newest backup this server made. An imported file never counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LatestBackup {
    pub filename: String,
    pub timestamp: String,
    pub size: i64,
}

/// One step of a restore, run on the host by an operator.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RestoreStep {
    pub id: String,
    pub description: String,
    pub command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RestoreGuidance {
    pub steps: Vec<RestoreStep>,
    pub command: String,
}

/// `GET /admin/backup/overview`. `None` means the server did not say.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupOverview {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retention: Option<BackupRetention>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule: Option<BackupOverviewSchedule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub totals: Option<BackupTotals>,
    pub latest: Option<LatestBackup>,
    /// `.sqlite` files that failed verification and are therefore not listed.
    pub skipped: usize,
    pub restore: RestoreGuidance,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_settings::tests::assert_wire_format;
    use serde_json::json;

    #[test]
    fn backup_bodies_keep_their_wire_format() {
        assert_wire_format::<Vec<BackupFile>>(json!([
            {
                "filename": "a.sqlite", "size": 4096, "timestamp": "2026-01-01T00:00:00Z",
                "checksum": "ab", "app_version": "v4.1.0", "kind": "sqlite-snapshot",
                "verified": true, "created_at": "2026-01-01T00:00:00Z", "imported_at": null,
            },
            {
                "filename": "b.sqlite", "size": 1, "timestamp": "2026-01-02T00:00:00Z",
                "app_version": null, "kind": "sqlite-snapshot", "verified": true,
                "created_at": null, "imported_at": "2026-01-02T00:00:00Z",
            },
        ]));
        assert_wire_format::<BackupRunResponse>(json!({
            "message": "Backup completed successfully", "filename": "a.sqlite", "size": 4096,
            "checksum": "", "timestamp": "2026-01-01T00:00:00Z",
        }));
        assert_wire_format::<BackupDeleteResponse>(
            json!({"message": "Backup deleted", "filename": "a.sqlite"}),
        );
        assert_wire_format::<BackupDownloadResponse>(json!({"url": "/api/v1/admin/backup/x"}));
        assert_wire_format::<BackupUploadResponse>(json!({
            "message": "Chunk received", "filename": "a.sqlite", "upload_id": "u1",
            "received": 1, "total": 3, "progress": 33.3, "complete": false,
        }));
        assert_wire_format::<BackupUploadResponse>(json!({
            "message": "Chunked upload completed", "filename": "a.sqlite", "upload_id": "u1",
            "size": 4096, "checksum": "ab", "received": 3, "total": 3, "progress": 100.0,
            "complete": true, "timestamp": "2026-01-01T00:00:00Z",
        }));

        let window = json!({
            "hour": 3, "optimal_hour": 3, "confidence": 0.5, "source": "metrics_history",
            "sample_count": 10, "distinct_hours": 4, "avg_cpu_pct": 1.5, "avg_memory_pct": 20.0,
            "combined_load_score": 7.25, "reason": "Quietest",
        });
        // A manual schedule leaves the next run out of a read and empty in the
        // answer to a change.
        assert_wire_format::<BackupSchedule>(json!({
            "mode": "manual", "running": false, "optimal_window": window,
        }));
        assert_wire_format::<BackupSchedule>(json!({
            "message": "Backup schedule mode updated", "mode": "manual", "running": false,
            "optimal_window": window, "next_backup_at": "",
        }));

        let mut overview = json!({
            "directory": "/var/lib/aetherflow/backups",
            "retention": {"maxBackups": 10, "maxAgeDays": 7},
            "schedule": {
                "mode": "smart", "optimalWindow": window, "nextRunAt": "2026-01-02T03:00:00Z",
                "lastRunAt": "2026-01-01T03:00:00Z", "running": true,
            },
            "totals": {"count": 1, "bytes": 4096},
            "latest": {"filename": "a.sqlite", "timestamp": "2026-01-01T00:00:00Z", "size": 4096},
            "skipped": 2,
            "restore": {
                "steps": [{"id": "verify", "description": "Check", "command": "sudo af"}],
                "command": "sudo af backup restore",
            },
        });
        assert_wire_format::<BackupOverview>(overview.clone());
        overview["latest"] = json!(null);
        overview["schedule"]["nextRunAt"] = json!(null);
        overview["schedule"]["lastRunAt"] = json!(null);
        assert_wire_format::<BackupOverview>(overview);
    }

    #[test]
    fn a_backup_from_an_older_server_still_lists() {
        let backup: BackupFile = serde_json::from_value(json!({
            "filename": "a.sqlite", "size": 4096, "checksum": "ab",
            "timestamp": "2026-01-01T00:00:00Z", "future": [],
        }))
        .unwrap();
        assert_eq!(backup.kind, BACKUP_KIND_SQLITE_SNAPSHOT);
        assert_eq!((backup.app_version, backup.verified), (None, false));
    }

    #[test]
    fn schedule_modes_round_trip_including_unknown_ones() {
        for (wire, mode) in [
            ("manual", BackupScheduleMode::Manual),
            ("smart", BackupScheduleMode::Smart),
            ("weekly", BackupScheduleMode::Other("weekly".into())),
        ] {
            assert_eq!(serde_json::to_value(&mode).unwrap(), wire);
            assert_eq!(mode.as_str(), wire);
            assert_eq!(BackupScheduleMode::from(wire.to_string()), mode);
            let schedule: BackupSchedule = serde_json::from_value(json!({"mode": wire})).unwrap();
            assert_eq!(schedule.mode, Some(mode));
        }
        assert!(serde_json::from_value::<SetBackupScheduleRequest>(json!({"mode": 5})).is_err());
    }

    #[test]
    fn an_overview_keeps_what_is_unknown_apart_from_zero() {
        let overview: BackupOverview = serde_json::from_value(json!({
            "totals": {"count": 0, "bytes": 0}, "latest": null, "skipped": 0,
            "restore": {"steps": []},
        }))
        .unwrap();
        assert_eq!(overview.totals, Some(BackupTotals { count: 0, bytes: 0 }));
        assert_eq!((overview.retention, overview.schedule), (None, None));

        let overview: BackupOverview = serde_json::from_value(json!({
            "schedule": {"mode": "manual", "optimalWindow": null},
        }))
        .unwrap();
        let schedule = overview.schedule.unwrap();
        assert_eq!(schedule.mode, Some(BackupScheduleMode::Manual));
        assert_eq!(schedule.optimal_window, None);

        // A number the server left out is an error, never a zero.
        for partial in [
            json!({"totals": {"count": 2}}),
            json!({"retention": {"maxBackups": 10}}),
            json!({"schedule": {"optimalWindow": {
                "hour": 3, "confidence": 0.5, "source": "metrics_history", "sample_count": 10,
                "distinct_hours": 4, "avg_cpu_pct": 1.5, "avg_memory_pct": 20.0,
                "combined_load_score": 7.25, "reason": "Quietest",
            }}}),
        ] {
            let error = serde_json::from_value::<BackupOverview>(partial).unwrap_err();
            assert!(error.to_string().starts_with("missing field"), "{error}");
        }
    }
}
