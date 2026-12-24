use super::{
    ARCHIVE_FORMAT, ARCHIVE_FORMAT_VERSION, DATABASE_SCHEMA_VERSION, MAX_PORTABLE_ROWS,
    MAX_TEXT_BYTES, OMITTED_TABLES, PROVENANCE_VERSION, REDACTED_FIELDS,
};
use crate::auth::api_error;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub(super) use af_models::api_streaming::portability::*;

pub(super) type PortabilityResult<T> = Result<T, PortabilityError>;

#[derive(Clone, Copy, Debug)]
pub(super) struct PortabilityError {
    pub(super) status: StatusCode,
    pub(super) code: &'static str,
    pub(super) message: &'static str,
}

impl PortabilityError {
    pub(super) const fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
        }
    }

    pub(super) const fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "admin_required",
            "Admin access required",
        )
    }

    pub(super) const fn invalid() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "invalid_streaming_archive",
            "The streaming archive is malformed or invalid",
        )
    }

    pub(super) const fn unsupported() -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unsupported_streaming_archive",
            "The streaming archive version is not supported",
        )
    }

    pub(super) const fn too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "streaming_archive_too_large",
            "The streaming archive exceeds the configured size or row limit",
        )
    }

    pub(super) const fn unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "streaming_portability_unavailable",
            "Streaming portability is temporarily unavailable",
        )
    }

    pub(super) const fn stale_preview() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "streaming_preview_changed",
            "Streaming data changed after preview; create and approve a new preview",
        )
    }

    pub(super) const fn invalid_approval() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "streaming_approval_invalid",
            "The approval token is invalid, expired, already used, or belongs to another actor",
        )
    }
}

impl IntoResponse for PortabilityError {
    fn into_response(self) -> Response {
        api_error(self.status, self.code, self.message)
    }
}

impl From<rusqlite::Error> for PortabilityError {
    fn from(error: rusqlite::Error) -> Self {
        tracing::error!(%error, "Streaming portability database operation failed");
        Self::unavailable()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ArchiveDigestView<'a> {
    pub(super) format: &'a str,
    pub(super) format_version: u16,
    pub(super) schema_version: u16,
    pub(super) provenance_version: u16,
    pub(super) exported_at: &'a str,
    pub(super) record_counts: &'a RecordCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) omitted_samples: Option<&'a OmittedSamples>,
    pub(super) redacted_fields: &'a [String],
    pub(super) omitted_tables: &'a [String],
    pub(super) data: &'a ArchiveData,
}

/// Checks on an archive that need this server's limits and format versions.
pub(super) trait ArchiveIntegrity {
    /// SHA-256 over the manifest (without its own digest) and the data.
    fn digest(&self) -> PortabilityResult<String>;
    fn validate(&self) -> PortabilityResult<()>;
    fn validate_rows(&self) -> PortabilityResult<()>;
}

impl ArchiveIntegrity for StreamingArchive {
    fn digest(&self) -> PortabilityResult<String> {
        let view = ArchiveDigestView {
            format: &self.manifest.format,
            format_version: self.manifest.format_version,
            schema_version: self.manifest.schema_version,
            provenance_version: self.manifest.provenance_version,
            exported_at: &self.manifest.exported_at,
            record_counts: &self.manifest.record_counts,
            omitted_samples: self.manifest.omitted_samples.as_ref(),
            redacted_fields: &self.manifest.redacted_fields,
            omitted_tables: &self.manifest.omitted_tables,
            data: &self.data,
        };
        let bytes = serde_json::to_vec(&view).map_err(|_| PortabilityError::invalid())?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }

    fn validate(&self) -> PortabilityResult<()> {
        if self.manifest.format != ARCHIVE_FORMAT
            || self.manifest.format_version != ARCHIVE_FORMAT_VERSION
            || self.manifest.schema_version != DATABASE_SCHEMA_VERSION
            || self.manifest.provenance_version != PROVENANCE_VERSION
        {
            return Err(PortabilityError::unsupported());
        }
        let expected_redactions = REDACTED_FIELDS
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>();
        let expected_omitted = OMITTED_TABLES
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>();
        if self.manifest.redacted_fields != expected_redactions
            || self.manifest.omitted_tables != expected_omitted
            || DateTimeCheck::is_invalid(&self.manifest.exported_at)
            || self
                .manifest
                .omitted_samples
                .as_ref()
                .is_some_and(OmittedSamples::is_empty)
        {
            return Err(PortabilityError::invalid());
        }
        let counts = self.data.counts();
        if self.manifest.record_counts != counts
            || counts
                .total()
                .filter(|total| *total <= MAX_PORTABLE_ROWS)
                .is_none()
        {
            return Err(PortabilityError::too_large());
        }
        self.validate_rows()?;
        if self.manifest.sha256.len() != 64
            || !self
                .manifest
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || self.digest()? != self.manifest.sha256.to_ascii_lowercase()
        {
            return Err(PortabilityError::invalid());
        }
        Ok(())
    }

    fn validate_rows(&self) -> PortabilityResult<()> {
        let mut history_ids = HashSet::with_capacity(self.data.history.len());
        let mut session_keys = HashSet::with_capacity(self.data.history.len());
        let mut event_keys = HashSet::with_capacity(self.data.history.len());
        for row in &self.data.history {
            if !history_ids.insert(row.id)
                || !session_keys.insert(row.session_key.clone())
                || !valid_history_text(row)
                || !matches!(
                    row.provenance.as_str(),
                    "legacy_unverified" | "observed_session" | "imported_event" | "item_summary"
                )
                || !matches!(
                    row.timestamp_certainty.as_str(),
                    "legacy_unverified"
                        | "observed"
                        | "source_event"
                        | "last_played"
                        | "unrecorded"
                )
                || !matches!(
                    row.byte_accuracy.as_str(),
                    "legacy_unverified" | "estimated" | "unrecorded"
                )
                || !matches!(
                    row.policy_status.as_str(),
                    "included" | "excluded" | "duplicate" | "ambiguous"
                )
                || row.completion_pct.is_some_and(|value| !value.is_finite())
            {
                return Err(PortabilityError::invalid());
            }
            if let Some(source_event_id) = row
                .source_event_id
                .as_deref()
                .filter(|value| !value.is_empty())
            {
                let event_key = (
                    row.provider.clone(),
                    row.server_id.clone(),
                    source_event_id.to_owned(),
                );
                if !event_keys.insert(event_key) {
                    return Err(PortabilityError::invalid());
                }
            }
        }

        let mut label_keys = HashSet::with_capacity(self.data.labels.len());
        for label in &self.data.labels {
            if !history_ids.contains(&label.history_id)
                || !matches!(label.kind.as_str(), "library" | "genre")
                || !valid_text(&label.value, MAX_TEXT_BYTES)
                || !valid_text(&label.name, MAX_TEXT_BYTES)
                || !label_keys.insert((label.history_id, label.kind.clone(), label.value.clone()))
            {
                return Err(PortabilityError::invalid());
            }
        }

        let mut sample_keys = HashSet::with_capacity(self.data.session_samples.len());
        for sample in &self.data.session_samples {
            if !history_ids.contains(&sample.history_id)
                || !(0..=60).contains(&sample.observed_secs)
                || sample.bitrate_bps < 0
                || !sample_keys.insert((sample.history_id, sample.sampled_at))
            {
                return Err(PortabilityError::invalid());
            }
        }

        let mut bandwidth_ids = HashSet::with_capacity(self.data.bandwidth_samples.len());
        for sample in &self.data.bandwidth_samples {
            if !bandwidth_ids.insert(sample.id)
                || !valid_text(&sample.provider, 256)
                || sample
                    .timestamp
                    .as_deref()
                    .is_some_and(|value| !valid_text(value, MAX_TEXT_BYTES))
            {
                return Err(PortabilityError::invalid());
            }
        }

        let policy = &self.data.tracking_policy;
        if !(0..=86_400).contains(&policy.minimum_watch_secs)
            || !(0..=300).contains(&policy.reconnect_window_secs)
            || !valid_text(&policy.excluded_users, MAX_TEXT_BYTES)
            || !valid_text(&policy.excluded_libraries, MAX_TEXT_BYTES)
            || !json_array(&policy.excluded_users)
            || !json_array(&policy.excluded_libraries)
        {
            return Err(PortabilityError::invalid());
        }
        Ok(())
    }
}

pub(super) struct DateTimeCheck;

impl DateTimeCheck {
    pub(super) fn is_invalid(value: &str) -> bool {
        chrono::DateTime::parse_from_rfc3339(value).is_err() || !valid_text(value, 128)
    }
}

pub(super) fn valid_history_text(row: &HistoryRecord) -> bool {
    [
        row.session_key.as_str(),
        row.provider.as_str(),
        row.server_name.as_str(),
        row.user_id.as_str(),
        row.user_name.as_str(),
        row.client_name.as_str(),
        row.item_id.as_str(),
        row.item_name.as_str(),
        row.item_type.as_str(),
        row.series_name.as_str(),
        row.series_id.as_str(),
        row.play_method.as_str(),
        row.container.as_str(),
        row.video_codec.as_str(),
        row.video_resolution.as_str(),
        row.audio_codec.as_str(),
        row.subtitle_codec.as_str(),
        row.hw_accel.as_str(),
        row.transcode_reasons.as_str(),
        row.server_id.as_str(),
        row.provenance.as_str(),
        row.timestamp_certainty.as_str(),
        row.byte_accuracy.as_str(),
        row.policy_status.as_str(),
    ]
    .iter()
    .all(|value| valid_text(value, MAX_TEXT_BYTES))
        && row
            .started_at
            .as_deref()
            .is_none_or(|value| valid_text(value, 128))
        && row
            .last_seen_at
            .as_deref()
            .is_none_or(|value| valid_text(value, 128))
        && row
            .ended_at
            .as_deref()
            .is_none_or(|value| valid_text(value, 128))
        && row
            .source_event_id
            .as_deref()
            .is_none_or(|value| valid_text(value, MAX_TEXT_BYTES))
}

pub(super) fn valid_text(value: &str, max_bytes: usize) -> bool {
    value.len() <= max_bytes && !value.contains('\0')
}

pub(super) fn json_array(value: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(value)
        .ok()
        .is_some_and(|parsed| parsed.is_array())
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AuditSummary<'a> {
    pub(super) counts: &'a RecordCounts,
    pub(super) snapshot_sha256: &'a str,
}
