//! Code that more than one tab needs: session and server state, API resources, form
//! widgets and localized components. Tab crates depend on this crate, and it depends
//! on none of them.
pub mod boundary;
pub mod busy;
pub mod contracts;
pub mod forms;
pub mod l10n;
pub mod sample;
pub mod state;
pub mod typed_feedback;

/// The id after `tab:` in a pending subtab, such as `wireguard` in `tab:wireguard`.
pub fn strip_tab_prefix(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let prefix = trimmed.as_bytes().get(..4)?;
    if prefix.eq_ignore_ascii_case(b"tab:") {
        Some(trimmed[4..].trim())
    } else {
        None
    }
}
