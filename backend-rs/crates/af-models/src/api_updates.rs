//! Bodies of `/system/update/*` and of an app deployment start.
//!
//! See [`crate::api_settings`] for how these types treat other releases.

use serde::{Deserialize, Serialize};

/// `GET /system/update/check`. A check that failed still answers: `error` then
/// names the reason and `message` explains it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateCheckResponse {
    /// Absent only when the server did not say; that is not "up to date".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_available: Option<bool>,
    pub current_version: String,
    pub latest_version: String,
    /// The release notes, or why the check failed.
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// When GitHub accepts requests again, after `github_rate_limited`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<String>,
}

/// `POST /system/update/run`. An update that finished before the answer was
/// sent also reports its result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateRunResponse {
    pub message: String,
    pub status: String,
    pub completed: bool,
    pub channel: String,
    pub engine: String,
    pub job_unit: String,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub result: Option<UpdateResult>,
}

/// How a finished update ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateResult {
    pub success: bool,
    #[serde(default)]
    pub error: String,
    pub exit_code: Option<i32>,
}

/// What the updater is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateState {
    Idle,
    Queued,
    Running,
    Complete,
    Failed,
    /// Stopped half-way; the host has to recover before another update.
    Interrupted,
    /// A state added by a newer server.
    #[serde(untagged)]
    Other(String),
}

impl UpdateState {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Idle => "idle",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Complete => "complete",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Other(state) => state,
        }
    }
}

/// `GET /system/update/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateStatusResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<UpdateState>,
    /// `deploy`, `rollback` or `restart`.
    pub action: Option<String>,
    #[serde(rename = "operationId")]
    pub operation_id: Option<String>,
    pub job_unit: String,
    /// The same unit while the update runs, otherwise empty.
    pub active_job_unit: String,
    /// The runner's own word for the state.
    pub status: String,
    pub completed: bool,
    pub success: bool,
    pub error: String,
    pub exit_code: Option<i32>,
}

/// `POST /auth/deploy/{appName}`: the deployment runs on, and `stream_target`
/// reports its progress.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeployStartedResponse {
    pub status: String,
    pub target: String,
    pub stream_target: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_settings::tests::assert_wire_format;
    use serde_json::json;

    #[test]
    fn update_bodies_keep_their_wire_format() {
        assert_wire_format::<UpdateCheckResponse>(json!({
            "updateAvailable": true, "currentVersion": "v4.0.0", "latestVersion": "v4.1.0",
            "message": "Notes", "url": "https://example.test/release",
        }));
        assert_wire_format::<UpdateCheckResponse>(json!({
            "updateAvailable": false, "currentVersion": "v4.0.0", "latestVersion": "Unknown",
            "message": "Rate limited", "error": "github_rate_limited",
            "retryAt": "2026-01-01T00:00:00Z",
        }));
        assert_wire_format::<UpdateStatusResponse>(json!({
            "state": "idle", "action": null, "operationId": null, "job_unit": "",
            "active_job_unit": "", "status": "idle", "completed": true, "success": false,
            "error": "", "exit_code": null,
        }));
        assert_wire_format::<UpdateStatusResponse>(json!({
            "state": "failed", "action": "deploy", "operationId": "unit", "job_unit": "unit",
            "active_job_unit": "", "status": "failed", "completed": true, "success": false,
            "error": "System update failed", "exit_code": 1,
        }));
        assert_wire_format::<DeployStartedResponse>(json!({
            "status": "Initiated deployment cycle", "target": "sonarr.aetherflow.local",
            "streamTarget": "/api/v1/auth/deploy/stream?appName=sonarr",
        }));
    }

    #[test]
    fn a_started_update_has_no_result_and_a_finished_one_does() {
        let started = json!({
            "message": "Started", "status": "initiated", "completed": false,
            "channel": "stable", "engine": "bash", "job_unit": "unit",
        });
        let run: UpdateRunResponse = serde_json::from_value(started.clone()).unwrap();
        assert_eq!(run.result, None);
        assert_eq!(serde_json::to_value(&run).unwrap(), started);

        let mut finished = started;
        finished["completed"] = json!(true);
        finished["success"] = json!(false);
        finished["error"] = json!("boom");
        finished["exit_code"] = json!(null);
        let run: UpdateRunResponse = serde_json::from_value(finished.clone()).unwrap();
        assert!(!run.result.as_ref().unwrap().success);
        assert_eq!(serde_json::to_value(&run).unwrap(), finished);
    }

    #[test]
    fn update_states_round_trip_including_unknown_ones() {
        for (wire, state) in [
            ("idle", UpdateState::Idle),
            ("queued", UpdateState::Queued),
            ("running", UpdateState::Running),
            ("complete", UpdateState::Complete),
            ("failed", UpdateState::Failed),
            ("interrupted", UpdateState::Interrupted),
            ("paused", UpdateState::Other("paused".into())),
        ] {
            assert_eq!(serde_json::to_value(&state).unwrap(), wire);
            assert_eq!(state.as_str(), wire);
            let status: UpdateStatusResponse =
                serde_json::from_value(json!({"state": wire, "phase": ""})).unwrap();
            assert_eq!(status.state, Some(state));
        }
        let status: UpdateStatusResponse = serde_json::from_value(json!({})).unwrap();
        assert_eq!(status.state, None);
    }
}
