//! Deserializers for fields whose sender is not always the current release.
//!
//! A body can carry a value of another type than expected. These helpers keep one
//! odd field from failing the whole body.
//! Use them only where such payloads are known to exist; everything else should
//! fail to decode and be reported.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// A string, or `None` for every other JSON type.
pub(crate) fn opt_text<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::String(text) => Some(text),
        _ => None,
    })
}

/// A string, or the empty string for every other JSON type.
pub(crate) fn text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(opt_text(deserializer)?.unwrap_or_default())
}

/// A boolean, or `None` for every other JSON type.
pub(crate) fn opt_bool<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<bool>, D::Error> {
    Ok(Value::deserialize(deserializer)?.as_bool())
}
