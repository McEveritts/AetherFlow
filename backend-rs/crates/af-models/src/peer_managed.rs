//! Shared first-line header for files that AetherFlow peer clustering owns on disk
//! (systemd units and drop-ins, tmpfiles rules, NFS exports, WireGuard configs, markers).
//!
//! `af-runner` writes these files when an operator enables a peer feature, and `af-release`
//! plus `deploy/release-manager.sh` re-render them during self-update. All three must agree on
//! the header, or the reconcilers treat every runner-written file as operator-owned and skip it.
//! `tests/test_release_manager.py` parses the two constants below to keep the shell copy in step.

/// Canonical header written as the first line of every peer-managed file.
pub const PEER_MANAGED_HEADER: &str =
    "# Managed by AetherFlow Peer Clustering. Do not edit manually.";

/// Header that v4.0.7–v4.1.0 self-update reconcilers expected (and wrote when re-rendering)
/// for distributed-transcode files. It is accepted when reading transcode files so any file
/// carrying it is still reconciled, and it is never written: re-rendering normalises it to
/// [`PEER_MANAGED_HEADER`].
pub const LEGACY_PEER_TRANSCODE_MANAGED_HEADER: &str =
    "# Managed by AetherFlow Peer Storage — DO NOT EDIT MANUALLY";

/// Returns `true` when the first line of `bytes`, without its `\n` or `\r\n` ending, is exactly
/// `header`. Only the header bytes and the line ending are inspected, so a bounded prefix read is
/// enough and the rest of the file need not be valid UTF-8. This matches `is_managed_transcode_file`
/// in `deploy/release-manager.sh`, which compares the whole first line after stripping one `\r`.
fn first_line_is(bytes: &[u8], header: &str) -> bool {
    match bytes.strip_prefix(header.as_bytes()) {
        Some(rest) => matches!(rest, [] | [b'\n', ..] | [b'\r'] | [b'\r', b'\n', ..]),
        None => false,
    }
}

/// Returns `true` when the first line of `bytes` is the canonical [`PEER_MANAGED_HEADER`].
pub fn is_peer_managed_bytes(bytes: &[u8]) -> bool {
    first_line_is(bytes, PEER_MANAGED_HEADER)
}

/// Returns `true` when the first line of a distributed-transcode file is the canonical header or
/// the legacy [`LEGACY_PEER_TRANSCODE_MANAGED_HEADER`].
pub fn is_peer_transcode_managed_bytes(bytes: &[u8]) -> bool {
    first_line_is(bytes, PEER_MANAGED_HEADER)
        || first_line_is(bytes, LEGACY_PEER_TRANSCODE_MANAGED_HEADER)
}

/// [`is_peer_managed_bytes`] for text.
pub fn is_peer_managed_text(text: &str) -> bool {
    is_peer_managed_bytes(text.as_bytes())
}

/// [`is_peer_transcode_managed_bytes`] for text.
pub fn is_peer_transcode_managed_text(text: &str) -> bool {
    is_peer_transcode_managed_bytes(text.as_bytes())
}

/// Largest header length in bytes. A bounded prefix read of at least this many bytes plus two
/// (for `\r\n`) is enough for [`is_peer_transcode_managed_bytes`] to decide.
pub const MAX_PEER_MANAGED_HEADER_LEN: usize =
    if PEER_MANAGED_HEADER.len() > LEGACY_PEER_TRANSCODE_MANAGED_HEADER.len() {
        PEER_MANAGED_HEADER.len()
    } else {
        LEGACY_PEER_TRANSCODE_MANAGED_HEADER.len()
    };

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcode_check_accepts_canonical_and_legacy_headers_only() {
        assert!(is_peer_transcode_managed_text(&format!(
            "{PEER_MANAGED_HEADER}\n[Service]\n"
        )));
        assert!(is_peer_transcode_managed_text(&format!(
            "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n[Service]\n"
        )));
        assert!(!is_peer_transcode_managed_text(
            "[Service]\nUser=jellyfin\n"
        ));
        assert!(!is_peer_managed_text(&format!(
            "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n"
        )));
        assert!(is_peer_transcode_managed_text(&format!(
            "{PEER_MANAGED_HEADER}\r\n[Service]\r\n"
        )));
        assert!(is_peer_transcode_managed_text(PEER_MANAGED_HEADER));
        // The whole first line must be the header, as in release-manager.sh.
        assert!(!is_peer_transcode_managed_text(&format!(
            "{PEER_MANAGED_HEADER} (edited)\n[Service]\n"
        )));
        assert!(!is_peer_transcode_managed_text(&format!(
            "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}X\n"
        )));
        assert!(!is_peer_transcode_managed_text(&format!(
            " {PEER_MANAGED_HEADER}\n"
        )));
        // A bounded prefix that cuts a multi-byte character after the header still matches.
        let mut prefix = format!("{PEER_MANAGED_HEADER}\n# caf\u{e9}").into_bytes();
        prefix.pop();
        assert!(std::str::from_utf8(&prefix).is_err());
        assert!(is_peer_transcode_managed_bytes(&prefix));
        assert!(is_peer_managed_bytes(&prefix));
        assert!(MAX_PEER_MANAGED_HEADER_LEN >= PEER_MANAGED_HEADER.len());
        assert!(MAX_PEER_MANAGED_HEADER_LEN >= LEGACY_PEER_TRANSCODE_MANAGED_HEADER.len());
    }
}
