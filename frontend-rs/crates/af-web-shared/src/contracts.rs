//! Reading API bodies that did not come through a `*_typed` client method.
use af_web_core::api::{decode_json, invalid_response, ApiError};
use serde::de::DeserializeOwned;
use serde_json::Value;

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
