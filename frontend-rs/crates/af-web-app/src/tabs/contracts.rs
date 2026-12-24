//! Typed compatibility boundary for partial snapshots and versioned domain APIs.
//! Unknown fields survive round trips.
use af_web_core::api::{decode_json, invalid_response, ApiError};
use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[cfg(test)]
mod helper_tests;
mod read;
pub use read::*;

/// Reads `value` as `T`, or says which field did not match. Show the error: it means the
/// server and this page disagree about the shape of the data.
pub fn try_decode<T: DeserializeOwned>(value: &Value) -> Result<T, ApiError> {
    decode_json(value.clone())
}
/// Reads every row of a list payload. One bad row fails the whole list, since a list that
/// is silently shorter looks correct.
pub fn try_rows<T: DeserializeOwned>(value: &Value) -> Result<Vec<T>, ApiError> {
    let rows = crate::state::try_json_rows_ref(value)?;
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            serde_json::from_value(row.clone()).map_err(|error| {
                invalid_response(format!("row {} of {}: {error}", index + 1, rows.len()))
            })
        })
        .collect()
}
/// Hides a mismatch: every field reads as its default. Use [`try_decode`] in new code.
pub fn decode<T: DeserializeOwned + Default>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap_or_default()
}
/// Hides a mismatch: rows that do not parse are dropped. Use [`try_rows`] in new code.
pub fn rows<T: DeserializeOwned>(value: &Value) -> Vec<T> {
    crate::state::json_rows(value)
        .into_iter()
        .filter_map(|row| serde_json::from_value(row).ok())
        .collect()
}
pub fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
pub fn string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::String(s) => s,
        Value::Null => String::new(),
        v => v.to_string(),
    })
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SharePolicyRecord {
    #[serde(deserialize_with = "string")]
    pub id: String,
    pub path: String,
    pub url: Option<String>,
    #[serde(alias = "expiresAt")]
    pub expires_at: Option<String>,
    #[serde(alias = "passwordRequired")]
    pub password_required: bool,
    #[serde(alias = "allowDownload")]
    pub allow_download: bool,
    pub revoked: bool,
    pub download_count: u64,
    pub max_downloads: Option<u64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct McBrowserPolicy {
    pub scope: String,
    pub permissions: BTreeMap<String, bool>,
    pub rules: Vec<McBrowserRule>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct McBrowserRule {
    pub path: String,
    pub allow: bool,
    pub regex: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ShareCreatedEnvelope {
    pub share: SharePolicyRecord,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct TusUploadLookup {
    #[serde(alias = "id")]
    pub upload_id: String,
    pub offset: Option<u64>,
    pub length: Option<u64>,
    pub exists: Option<bool>,
    pub path: String,
    pub fingerprint: String,
    pub status: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
