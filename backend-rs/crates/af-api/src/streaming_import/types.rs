use crate::auth::{api_error, AuthUser};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

pub use af_models::api_streaming::imports::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamingImportError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl StreamingImportError {
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code,
            message: message.into(),
        }
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "admin_required",
            message: message.into(),
        }
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code,
            message: message.into(),
        }
    }

    pub fn unprocessable(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code,
            message: message.into(),
        }
    }

    pub fn unavailable(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "streaming_import_internal_error",
            message: message.into(),
        }
    }
}

impl From<rusqlite::Error> for StreamingImportError {
    fn from(error: rusqlite::Error) -> Self {
        tracing::error!(%error, "Streaming import/reconciliation SQLite error");
        Self::internal(format!("Database operation failed: {error}"))
    }
}

impl IntoResponse for StreamingImportError {
    fn into_response(self) -> Response {
        api_error(self.status, self.code, &self.message)
    }
}

pub type ImportResult<T> = Result<T, StreamingImportError>;

pub(super) fn ensure_admin(user: &AuthUser) -> ImportResult<()> {
    if user.role == "admin" {
        Ok(())
    } else {
        Err(StreamingImportError::forbidden(
            "Administrative privileges are required for streaming import, policy, and reconciliation endpoints",
        ))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct SignedApprovalTokenPayload {
    pub(super) version: u8,
    pub(super) actor_id: i64,
    pub(super) preview_hash: String,
    pub(super) history_revision: i64,
    pub(super) history_rows: i64,
    pub(super) candidate_ids: Vec<i64>,
    pub(super) issued_at: i64,
    pub(super) expires_at: i64,
}
