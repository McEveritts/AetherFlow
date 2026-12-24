//! JSON bodies of the file manager (`/auth/mcbrowser/*`), the shared folder
//! (`/auth/fileshare`, `/admin/fileshare/*`) and the host folder picker.
//!
//! `af-api` serializes these types and the dashboard deserializes them, so a renamed
//! field stops the build instead of blanking a page. Response types also have to read
//! what an older or newer server sends through `/api/v1/peers/{id}/*`: unknown fields
//! are ignored, fields that are not needed to identify a row have defaults, and closed
//! sets of strings keep a value they do not know in an `Other` variant.

use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ops::Deref;

/// Settings a newer server knows and this build does not. Documents that are read,
/// edited and written back carry them along so that saving does not drop them.
pub type UnknownFields = BTreeMap<String, Value>;

/// A list of rows that survives one bad row.
///
/// It serializes as a plain JSON array. When reading, a row that does not match `T` is
/// left out and counted in [`unreadable`](Self::unreadable), so a page can keep showing
/// the other files and say that something is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowList<T> {
    rows: Vec<T>,
    unreadable: usize,
}

impl<T> RowList<T> {
    /// Rows the server sent that this build could not read.
    pub const fn unreadable(&self) -> usize {
        self.unreadable
    }

    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.rows.retain(keep);
    }
}

impl<T> Default for RowList<T> {
    fn default() -> Self {
        Vec::new().into()
    }
}

impl<T> From<Vec<T>> for RowList<T> {
    fn from(rows: Vec<T>) -> Self {
        Self {
            rows,
            unreadable: 0,
        }
    }
}

impl<T> FromIterator<T> for RowList<T> {
    fn from_iter<I: IntoIterator<Item = T>>(rows: I) -> Self {
        rows.into_iter().collect::<Vec<_>>().into()
    }
}

impl<T> IntoIterator for RowList<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.rows.into_iter()
    }
}

impl<'a, T> IntoIterator for &'a RowList<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter()
    }
}

impl<T> Deref for RowList<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.rows
    }
}

impl<T: Serialize> Serialize for RowList<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.rows.serialize(serializer)
    }
}

impl<'de, T: de::DeserializeOwned> Deserialize<'de> for RowList<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Read as a `Value`, not an `Option`: serde turns a missing key into `None`, and a
        // missing list has to be an error rather than an empty folder.
        let values = match Value::deserialize(deserializer)? {
            Value::Array(values) => values,
            Value::Null => Vec::new(),
            _ => return Err(de::Error::custom("expected a list")),
        };
        let sent = values.len();
        let rows: Vec<T> = values
            .into_iter()
            .filter_map(|value| T::deserialize(value).ok())
            .collect();
        Ok(Self {
            unreadable: sent - rows.len(),
            rows,
        })
    }
}

/// A closed set of strings on our side that another release may have extended.
macro_rules! open_enum {
    (
        $(#[$meta:meta])*
        $name:ident {
            $($(#[$variant_meta:meta])* $variant:ident = $wire:literal $(| $alias:literal)*),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$variant_meta])* $variant,)+
            /// A value from another release, kept exactly as it was sent.
            Other(String),
        }

        impl $name {
            /// The variant for `raw`, or `None` when this build does not know it.
            pub fn known(raw: &str) -> Option<Self> {
                match raw {
                    $($wire $(| $alias)* => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $wire,)+
                    Self::Other(raw) => raw,
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = String::deserialize(deserializer)?;
                Ok(Self::known(&raw).unwrap_or(Self::Other(raw)))
            }
        }
    };
}

// ── Listings ────────────────────────────────────────────────────────────────

/// One file or folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub path: String,
    /// `file`, `directory`, `symlink` or `other`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub modified: Option<String>,
}

/// An [`Entry`] in a folder listing. Links also say what they point at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserEntry {
    #[serde(flatten)]
    pub entry: Entry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_kind: Option<String>,
}

impl BrowserEntry {
    /// The kind that decides how the entry opens: a link counts as its target.
    pub fn opens_as(&self) -> &str {
        match self.target_kind.as_deref() {
            Some(target) if self.entry.kind == "symlink" => target,
            _ => &self.entry.kind,
        }
    }
}

impl From<Entry> for BrowserEntry {
    fn from(entry: Entry) -> Self {
        Self {
            entry,
            target_kind: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntriesResponse {
    /// The folder that was listed. The page compares it with the folder it asked for.
    pub path: String,
    pub entries: RowList<BrowserEntry>,
    #[serde(default)]
    pub max_upload_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub entries: RowList<Entry>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_interpretation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_powered: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfoResponse {
    pub entry: Entry,
    #[serde(default)]
    pub checksums: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_files: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_dirs: Option<u64>,
}

// ── Reading and writing files ───────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewResponse {
    #[serde(default)]
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub truncated: bool,
}

/// A file opened in the editor. `content` has no default: an editor that opened a file
/// as empty because the field was missing would save the empty text over the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentResponse {
    #[serde(default)]
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub etag: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutContentRequest {
    pub content: String,
    pub etag: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutContentResponse {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub etag: String,
    #[serde(default)]
    pub accounting_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateDirectoryRequest {
    pub path: String,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub parents: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateFileRequest {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteRecursiveRequest {
    pub path: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationSuccessResponse {
    #[serde(default)]
    pub success: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSuccessResponse {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub accounting_pending: bool,
}

/// What a copy or move does when the destination exists. Only sent in requests, so an
/// unknown value is refused rather than guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OperationConflictPolicy {
    #[default]
    Error,
    Overwrite,
    KeepBoth,
}

impl OperationConflictPolicy {
    pub const EXPECTED: &'static str = "Invalid conflict resolution policy: expected 'error', 'overwrite' ('override'), or 'keep-both' ('rename')";

    pub fn known(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "error" | "fail" | "none" => Some(Self::Error),
            "overwrite" | "override" | "replace" => Some(Self::Overwrite),
            "keep-both" | "keep_both" | "keepboth" | "rename" => Some(Self::KeepBoth),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Overwrite => "overwrite",
            Self::KeepBoth => "keep-both",
        }
    }
}

impl Serialize for OperationConflictPolicy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for OperationConflictPolicy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::known(&raw).ok_or_else(|| de::Error::custom(Self::EXPECTED))
    }
}

/// Body of both the copy and the rename/move endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyMoveRequest {
    pub from: String,
    pub to: String,
    #[serde(
        default,
        alias = "policy",
        alias = "on_conflict",
        alias = "onConflict",
        skip_serializing_if = "Option::is_none"
    )]
    pub conflict: Option<OperationConflictPolicy>,
    #[serde(
        default,
        rename = "override",
        alias = "overwrite",
        alias = "replace",
        skip_serializing_if = "Option::is_none"
    )]
    pub overwrite_existing: Option<bool>,
    #[serde(
        default,
        alias = "keep_both",
        alias = "keepBoth",
        skip_serializing_if = "Option::is_none"
    )]
    pub rename: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyMoveResponse {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub accounting_pending: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveRequest {
    pub paths: Vec<String>,
    pub format: String,
}

/// `url` carries a single-use download ticket, so it is left out of `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveTicketResponse {
    pub url: String,
    #[serde(default)]
    pub filename: String,
}

impl std::fmt::Debug for ArchiveTicketResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArchiveTicketResponse")
            .field("filename", &self.filename)
            .finish_non_exhaustive()
    }
}

/// An unfinished upload that can be resumed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadSessionSummary {
    pub id: String,
    pub path: String,
    pub length: u64,
    pub offset: u64,
    #[serde(default)]
    pub status: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverUploadsResponse {
    pub uploads: RowList<UploadSessionSummary>,
}

// ── Access policy, preferences and usage ────────────────────────────────────

/// What an account may do with files. A server always sends every permission it knows;
/// `None` means it did not say, which the page shows as unrecorded instead of denied.
/// Only `Some(true)` allows anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyPermissions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rename: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modify: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execute: Option<bool>,
    #[serde(flatten)]
    pub extra: UnknownFields,
}

impl PolicyPermissions {
    /// What an account may do until an administrator saves a policy for it.
    pub fn standard() -> Self {
        Self {
            read: Some(true),
            create: Some(true),
            rename: Some(true),
            modify: Some(true),
            delete: Some(true),
            share: Some(true),
            download: Some(true),
            execute: Some(false),
            extra: UnknownFields::new(),
        }
    }

    /// True when every permission has a recorded answer.
    pub fn is_complete(&self) -> bool {
        let Self {
            read,
            create,
            rename,
            modify,
            delete,
            share,
            download,
            execute,
            extra: _,
        } = self;
        [
            read, create, rename, modify, delete, share, download, execute,
        ]
        .into_iter()
        .all(Option::is_some)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleExpression {
    pub raw: String,
    #[serde(flatten)]
    pub extra: UnknownFields,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRule {
    pub path: String,
    pub allow: bool,
    #[serde(default)]
    pub regex: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regexp: Option<RuleExpression>,
    #[serde(flatten)]
    pub extra: UnknownFields,
}

/// The file access policy of one account.
///
/// `rules` is a plain list on purpose: rules apply in order, so showing the policy
/// without a rule that could not be read would misstate who can open what.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDocument {
    pub permissions: PolicyPermissions,
    #[serde(default)]
    pub rules: Vec<PathRule>,
    #[serde(default)]
    pub scope: String,
    #[serde(flatten)]
    pub extra: UnknownFields,
}

impl PolicyDocument {
    /// The policy of an account nobody has saved a policy for.
    pub fn standard() -> Self {
        Self {
            permissions: PolicyPermissions::standard(),
            ..Self::default()
        }
    }

    /// True when any part of the document names a field this build does not know.
    pub fn has_unknown_fields(&self) -> bool {
        !self.extra.is_empty()
            || !self.permissions.extra.is_empty()
            || self.rules.iter().any(|rule| {
                !rule.extra.is_empty()
                    || rule
                        .regexp
                        .as_ref()
                        .is_some_and(|expression| !expression.extra.is_empty())
            })
    }
}

open_enum! {
    ViewMode {
        List = "list",
        Grid = "grid" | "mosaic",
        Gallery = "gallery" | "mosaic gallery" | "mosaic_gallery",
    }
}

open_enum! {
    SortField {
        Name = "name",
        Size = "size",
        Modified = "modified",
    }
}

open_enum! {
    SortDirection {
        Asc = "asc",
        Desc = "desc",
    }
}

/// How one account likes its file list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PreferencesDocument {
    pub view: ViewMode,
    pub sort: SortField,
    pub direction: SortDirection,
    pub show_hidden: bool,
    pub single_click: bool,
    pub natural_sort: bool,
    pub redirect_after_copy_move: bool,
    pub date_format: bool,
    #[serde(alias = "ace_editor_theme", alias = "aceEditorTheme")]
    pub editor_theme: String,
    pub locale: String,
    #[serde(flatten)]
    pub extra: UnknownFields,
}

impl Default for PreferencesDocument {
    fn default() -> Self {
        Self {
            view: ViewMode::List,
            sort: SortField::Name,
            direction: SortDirection::Asc,
            show_hidden: false,
            single_click: false,
            natural_sort: true,
            redirect_after_copy_move: false,
            date_format: false,
            editor_theme: "chrome".to_string(),
            locale: "en".to_string(),
            extra: UnknownFields::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageResponse {
    pub used_bytes: u64,
    /// Zero means no limit.
    #[serde(default)]
    pub quota_bytes: u64,
    #[serde(default)]
    pub status: String,
}

// ── Audit events and the event queue ────────────────────────────────────────

open_enum! {
    /// What happened to a file. Servers also accept the variant names in requests.
    McBrowserEventTrigger {
        UploadCompleted = "upload_completed" | "UploadCompleted",
        EntryDeleted = "entry_deleted" | "EntryDeleted",
        FileSaved = "file_saved" | "FileSaved",
        EntryCopied = "entry_copied" | "EntryCopied",
        EntryRenamed = "entry_renamed" | "EntryRenamed",
        ShareCreated = "share_created" | "ShareCreated",
        ShareRevoked = "share_revoked" | "ShareRevoked",
    }
}

open_enum! {
    AuditEventStatus {
        Pending = "pending",
        Completed = "completed",
        Failed = "failed",
    }
}

open_enum! {
    EventQueueStatus {
        Queued = "queued" | "pending",
        Acknowledged = "acknowledged" | "acked" | "completed",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McBrowserAuditEvent {
    pub event_id: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub user_id: i64,
    #[serde(default)]
    pub username: String,
    pub trigger: McBrowserEventTrigger,
    #[serde(default)]
    pub relative_path: String,
    #[serde(default)]
    pub destination_path: Option<String>,
    #[serde(default)]
    pub byte_delta: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McBrowserAuditRecord {
    #[serde(flatten)]
    pub event: McBrowserAuditEvent,
    pub status: AuditEventStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McBrowserQueuedEventTask {
    #[serde(default)]
    pub queue_id: i64,
    pub event_id: String,
    pub status: EventQueueStatus,
    pub event: McBrowserAuditEvent,
    #[serde(default)]
    pub enqueued_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_at: Option<String>,
}

/// The event queue switch. It is sent under two names, `enabled` and `queue_enabled`;
/// a reader takes whichever is present and prefers `enabled`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventSettingsDocument {
    pub enabled: bool,
    pub extra: UnknownFields,
}

impl Serialize for EventSettingsDocument {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            enabled: bool,
            queue_enabled: bool,
            #[serde(flatten)]
            extra: &'a UnknownFields,
        }
        Wire {
            enabled: self.enabled,
            queue_enabled: self.enabled,
            extra: &self.extra,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for EventSettingsDocument {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            enabled: Option<bool>,
            queue_enabled: Option<bool>,
            #[serde(flatten)]
            extra: UnknownFields,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            enabled: wire
                .enabled
                .or(wire.queue_enabled)
                .ok_or_else(|| de::Error::missing_field("enabled"))?,
            extra: wire.extra,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEventsListResponse {
    pub events: RowList<McBrowserAuditRecord>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventQueueListResponse {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub queue_enabled: bool,
    pub tasks: RowList<McBrowserQueuedEventTask>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcknowledgeQueueTaskResponse {
    #[serde(default)]
    pub success: bool,
    pub task: McBrowserQueuedEventTask,
}

// ── Media previews ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageResolution {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleTrackInfo {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub format: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitlesDiscoveryResponse {
    #[serde(default)]
    pub path: String,
    pub subtitles: RowList<SubtitleTrackInfo>,
}

/// Answer of the media info endpoint, and of the `inspect_media_metadata` action.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaMetadataResponse {
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub modified: Option<String>,
    #[serde(default)]
    pub resolution: Option<ImageResolution>,
    #[serde(default)]
    pub subtitles: RowList<SubtitleTrackInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpubChapter {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub paragraphs: Vec<String>,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpubBookPreview {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub chapters: RowList<EpubChapter>,
}

// ── Actions ─────────────────────────────────────────────────────────────────

/// Body of `POST /mcbrowser/actions`.
///
/// It is written with an `action` tag. Reading is strict, because the body starts work
/// on the server: unknown fields and actions are refused. The single-key form
/// (`{"ExtractArchive": {...}}`) is accepted as well.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "action")]
pub enum Action {
    #[serde(rename = "compute_checksums")]
    ComputeChecksums {
        path: String,
        algorithms: Vec<String>,
    },
    #[serde(rename = "extract_archive")]
    ExtractArchive {
        archive_path: String,
        destination_dir: String,
    },
    #[serde(rename = "create_archive")]
    CreateArchive {
        source_paths: Vec<String>,
        destination_path: String,
        format: String,
    },
    #[serde(rename = "inspect_media_metadata")]
    InspectMediaMetadata { path: String },
}

impl Action {
    pub const fn is_mutating(&self) -> bool {
        matches!(
            self,
            Self::ExtractArchive { .. } | Self::CreateArchive { .. }
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawComputeChecksumsPayload {
    path: String,
    #[serde(default)]
    algorithms: Option<AlgorithmsSpec>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AlgorithmsSpec {
    List(Vec<String>),
    Csv(String),
}

impl AlgorithmsSpec {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::List(list) => list,
            Self::Csv(raw) => raw
                .split(',')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExtractArchivePayload {
    archive_path: String,
    destination_dir: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCreateArchivePayload {
    source_paths: Vec<String>,
    destination_path: String,
    format: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInspectMediaMetadataPayload {
    path: String,
}

#[derive(Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
enum TaggedActionWire {
    #[serde(
        rename = "compute_checksums",
        alias = "ComputeChecksums",
        alias = "computeChecksums"
    )]
    ComputeChecksums(RawComputeChecksumsPayload),
    #[serde(
        rename = "extract_archive",
        alias = "ExtractArchive",
        alias = "extractArchive"
    )]
    ExtractArchive(RawExtractArchivePayload),
    #[serde(
        rename = "create_archive",
        alias = "CreateArchive",
        alias = "createArchive"
    )]
    CreateArchive(RawCreateArchivePayload),
    #[serde(
        rename = "inspect_media_metadata",
        alias = "InspectMediaMetadata",
        alias = "inspectMediaMetadata"
    )]
    InspectMediaMetadata(RawInspectMediaMetadataPayload),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum ExternalActionWire {
    #[serde(
        rename = "ComputeChecksums",
        alias = "compute_checksums",
        alias = "computeChecksums"
    )]
    ComputeChecksums(RawComputeChecksumsPayload),
    #[serde(
        rename = "ExtractArchive",
        alias = "extract_archive",
        alias = "extractArchive"
    )]
    ExtractArchive(RawExtractArchivePayload),
    #[serde(
        rename = "CreateArchive",
        alias = "create_archive",
        alias = "createArchive"
    )]
    CreateArchive(RawCreateArchivePayload),
    #[serde(
        rename = "InspectMediaMetadata",
        alias = "inspect_media_metadata",
        alias = "inspectMediaMetadata"
    )]
    InspectMediaMetadata(RawInspectMediaMetadataPayload),
}

impl From<ExternalActionWire> for TaggedActionWire {
    fn from(wire: ExternalActionWire) -> Self {
        match wire {
            ExternalActionWire::ComputeChecksums(payload) => Self::ComputeChecksums(payload),
            ExternalActionWire::ExtractArchive(payload) => Self::ExtractArchive(payload),
            ExternalActionWire::CreateArchive(payload) => Self::CreateArchive(payload),
            ExternalActionWire::InspectMediaMetadata(payload) => {
                Self::InspectMediaMetadata(payload)
            }
        }
    }
}

impl TryFrom<TaggedActionWire> for Action {
    type Error = &'static str;

    fn try_from(wire: TaggedActionWire) -> Result<Self, Self::Error> {
        Ok(match wire {
            TaggedActionWire::ComputeChecksums(payload) => {
                let algorithms = payload
                    .algorithms
                    .map(AlgorithmsSpec::into_vec)
                    .unwrap_or_default();
                if algorithms.is_empty() {
                    return Err("At least one checksum algorithm is required");
                }
                Self::ComputeChecksums {
                    path: payload.path,
                    algorithms,
                }
            }
            TaggedActionWire::ExtractArchive(payload) => Self::ExtractArchive {
                archive_path: payload.archive_path,
                destination_dir: payload.destination_dir,
            },
            TaggedActionWire::CreateArchive(payload) => Self::CreateArchive {
                source_paths: payload.source_paths,
                destination_path: payload.destination_path,
                format: payload.format,
            },
            TaggedActionWire::InspectMediaMetadata(payload) => {
                Self::InspectMediaMetadata { path: payload.path }
            }
        })
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let Some(object) = value.as_object() else {
            return Err(de::Error::custom(
                "Action request payload must be a JSON object",
            ));
        };
        let wire: TaggedActionWire = if object.contains_key("action") {
            serde_json::from_value(value).map_err(de::Error::custom)?
        } else if object.len() == 1 {
            serde_json::from_value::<ExternalActionWire>(value)
                .map_err(de::Error::custom)?
                .into()
        } else {
            return Err(de::Error::custom(
                "Action payload must specify a closed 'action' tag or single enum variant with no unknown fields",
            ));
        };
        Self::try_from(wire).map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeChecksumsActionResult {
    pub path: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub checksums: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractArchiveActionResult {
    pub archive_path: String,
    pub destination_dir: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub extracted_files: u64,
    #[serde(default)]
    pub extracted_directories: u64,
    #[serde(default)]
    pub extracted_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateArchiveActionResult {
    pub destination_path: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub entry_count: u64,
    #[serde(default)]
    pub archive_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action")]
pub enum ActionResponse {
    #[serde(rename = "compute_checksums")]
    ComputeChecksums {
        #[serde(default)]
        success: bool,
        #[serde(flatten)]
        result: ComputeChecksumsActionResult,
    },
    #[serde(rename = "extract_archive")]
    ExtractArchive {
        #[serde(default)]
        success: bool,
        #[serde(flatten)]
        result: ExtractArchiveActionResult,
    },
    #[serde(rename = "create_archive")]
    CreateArchive {
        #[serde(default)]
        success: bool,
        #[serde(flatten)]
        result: CreateArchiveActionResult,
    },
    #[serde(rename = "inspect_media_metadata")]
    InspectMediaMetadata {
        #[serde(default)]
        success: bool,
        #[serde(flatten)]
        result: MediaMetadataResponse,
    },
}

// ── Shared folder on the server (`/auth/fileshare`) ─────────────────────────

/// One file or folder of the shared folder. The listing is a bare array of these.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFileEntry {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    /// `null` when the file system does not report a time.
    #[serde(default, rename = "modTime")]
    pub mod_time: Option<String>,
    /// With the leading dot; empty for folders and files without one.
    #[serde(default)]
    pub extension: String,
    #[serde(default, rename = "isDir")]
    pub is_dir: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFileUploadResponse {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub filename: String,
    /// False while more chunks of the same file are expected.
    pub complete: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFileDeleteResponse {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub filename: String,
}

// ── Host folder picker ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDirectoryEntry {
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub mod_time: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDirectoryListing {
    pub current_path: String,
    /// Empty when the parent is outside the folders an administrator may browse.
    #[serde(default)]
    pub parent_path: String,
    pub directories: Vec<String>,
    #[serde(default)]
    pub entries: RowList<HostDirectoryEntry>,
}

#[cfg(test)]
#[path = "api_files_tests.rs"]
mod tests;
