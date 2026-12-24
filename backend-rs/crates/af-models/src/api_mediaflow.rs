//! JSON bodies of the MediaFlow page: `/api/v1/admin/mediaflow/*` and the MediaFlow events on
//! `/api/v1/auth/deploy/stream?appName=mediaflow_engine`.
//!
//! `af-api` and `af-services` serialize these types and the WASM frontend deserializes them. The
//! dashboard also reads them from peer servers on other releases, so responses default missing
//! keys and ignore unknown ones.

use serde::{Deserialize, Serialize};

/// One row of `GET /admin/mediaflow/queue`, which returns a bare array.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MediaflowQueueItem {
    pub id: i64,
    pub file_path: String,
    pub status: String,
    pub original_codec: String,
    pub original_size: i64,
    pub new_codec: String,
    pub new_size: i64,
    pub error_log: String,
    pub created_at: String,
    /// Empty when the row predates source identity checks.
    pub source_fingerprint: String,
    pub source_size: i64,
    pub source_mtime_sec: i64,
    pub identity_bound: bool,
}

/// Body of `POST /admin/mediaflow/scan`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaflowScanRequest {
    pub directory: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaflowScanResponse {
    pub message: String,
    pub directory: String,
    pub resuming_from_cursor: Option<String>,
}

/// Optional body of `POST /admin/mediaflow/approve/:id`: the source the operator reviewed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaflowApproveRequest {
    #[serde(
        rename = "sourceFingerprint",
        alias = "source_fingerprint",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_fingerprint: Option<String>,
}

/// Result of approving, declining or cancelling a queue item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MediaflowDecisionResponse {
    pub message: String,
    pub id: i64,
    pub status: String,
    /// Sent for approvals only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_fingerprint: Option<String>,
}

/// One server-sent event of the MediaFlow progress stream.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaflowProgressEvent {
    /// `idle`, `running`, `completed`, `failed`, `cancelled` or `needs_rescan`; newer servers may
    /// add values.
    pub status: String,
    /// Media file being transcoded. Absent from scan and idle events.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Percent complete, 0 to 100.
    pub progress: i32,
    pub message: String,
    /// Set when a scan finished: `true` if files remain for a later scan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Bodies as the API sent them before these types were shared, with every key present.
    #[test]
    fn bodies_keep_their_wire_format() {
        #[track_caller]
        fn assert_wire<T: Serialize + serde::de::DeserializeOwned>(body: serde_json::Value) {
            let value: T = serde_json::from_value(body.clone()).unwrap();
            assert_eq!(serde_json::to_value(value).unwrap(), body);
        }
        assert_wire::<Vec<MediaflowQueueItem>>(json!([{
            "id": 7,
            "filePath": "/srv/media/a.mkv",
            "status": "PENDING",
            "originalCodec": "h264",
            "originalSize": 1000,
            "newCodec": "hevc",
            "newSize": 500,
            "errorLog": "Failed once",
            "createdAt": "2026-12-01 00:00:00",
            "sourceFingerprint": "v1:sha256:abc",
            "sourceSize": 1000,
            "sourceMtimeSec": 1_800_000_000,
            "identityBound": true,
        }]));
        assert_wire::<MediaflowScanRequest>(json!({
            "directory": "/srv/media",
            "cursor": "a.mkv",
            "reset": true,
        }));
        assert_wire::<MediaflowScanRequest>(json!({ "directory": "/srv/media" }));
        assert_wire::<MediaflowScanResponse>(json!({
            "message": "Scan started",
            "directory": "/srv/media",
            "resuming_from_cursor": "a.mkv",
        }));
        assert_eq!(
            serde_json::to_value(MediaflowScanResponse::default()).unwrap()["resuming_from_cursor"],
            serde_json::Value::Null
        );
        assert_wire::<MediaflowDecisionResponse>(json!({
            "message": "Approved",
            "id": 7,
            "status": "APPROVED",
            "sourceFingerprint": "v1:sha256:abc",
        }));
        assert_wire::<MediaflowDecisionResponse>(json!({
            "message": "Declined",
            "id": 7,
            "status": "DECLINED",
        }));
        assert_wire::<MediaflowProgressEvent>(json!({
            "status": "running",
            "file": "/srv/media/a.mkv",
            "progress": 40,
            "message": "Transcoding",
        }));
        assert_wire::<MediaflowProgressEvent>(json!({
            "status": "completed",
            "progress": 100,
            "message": "Scan finished",
            "truncated": true,
        }));
    }

    #[test]
    fn queue_rows_tolerate_missing_and_unknown_keys() {
        let row: MediaflowQueueItem =
            serde_json::from_value(json!({"id": 7, "status": "PROCESSING", "laterKey": [1]}))
                .unwrap();
        assert_eq!(row.id, 7);
        assert_eq!(row.status, "PROCESSING");
        assert!(row.source_fingerprint.is_empty());
        assert!(!row.identity_bound);
    }

    #[test]
    fn progress_events_omit_fields_that_do_not_apply() {
        let idle = MediaflowProgressEvent {
            status: "idle".into(),
            message: "MediaFlow Engine idle".into(),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&idle).unwrap(),
            json!({"status": "idle", "progress": 0, "message": "MediaFlow Engine idle"})
        );
    }

    #[test]
    fn approval_accepts_both_fingerprint_spellings() {
        for key in ["sourceFingerprint", "source_fingerprint"] {
            let request: MediaflowApproveRequest =
                serde_json::from_value(json!({ key: "v1:sha256:abc" })).unwrap();
            assert_eq!(request.source_fingerprint.as_deref(), Some("v1:sha256:abc"));
        }
        assert_eq!(
            serde_json::to_value(MediaflowApproveRequest::default()).unwrap(),
            json!({})
        );
    }
}
