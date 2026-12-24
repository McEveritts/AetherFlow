//! JSON bodies of share links: the owner's list (`/auth/mcbrowser/shares`) and the public
//! page (`/public/mcbrowser/shares/{token}`).
//!
//! The public responses are readable by anyone who has the link. Do not add a field to
//! [`PublicShareMetadataResponse`], [`UnlockShareResponse`] or [`PublicEntriesResponse`]
//! without treating it as published.
//!
//! Types that hold a password, an access token or the link itself do not print it: they
//! have no `Debug`, or one that leaves the secret out.

use crate::api_files::{Entry, RowList};
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateShareRequest {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_download: Option<bool>,
}

/// One share link as its owner sees it. `url` contains the token that opens the share and
/// is only sent when the link is created.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareRecord {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_directory: bool,
    #[serde(default)]
    pub password_required: bool,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub allow_download: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub url: Option<String>,
}

impl fmt::Debug for ShareRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShareRecord")
            .field("id", &self.id)
            .field("path", &self.path)
            .field("name", &self.name)
            .field("is_directory", &self.is_directory)
            .field("password_required", &self.password_required)
            .field("expires_at", &self.expires_at)
            .field("allow_download", &self.allow_download)
            .field("created_at", &self.created_at)
            .field("url", &self.url.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListSharesResponse {
    pub shares: RowList<ShareRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateShareResponse {
    pub share: ShareRecord,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicShareMetadataResponse {
    pub name: String,
    #[serde(default)]
    pub is_directory: bool,
    #[serde(default)]
    pub password_required: bool,
    #[serde(default)]
    pub allow_download: bool,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockShareRequest {
    #[serde(default)]
    pub password: String,
}

/// The browser gets the same token in a cookie, so the page does not need to read this.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockShareResponse {
    pub success: bool,
    pub access_token: String,
    pub expires_in: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicEntriesResponse {
    /// The folder that was listed. The page compares it with the folder it asked for.
    pub path: String,
    pub entries: RowList<Entry>,
}

#[cfg(test)]
#[path = "api_shares_tests.rs"]
mod tests;
