//! Page-local Lucide stroke icons for McBrowser & File Share (`Files v2`).
//!
//! Only shapes absent from `af_web_ui::IconName` live here. Renders inline SVG
//! with the same attributes and `.af-icon` sizing contract as `af_web_ui::Icon`.
use leptos::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FxIconName {
    Archive,
    ArrowDown,
    ArrowUpDown,
    ChevronLeft,
    ChevronRight,
    CornerUpLeft,
    Download,
    ExternalLink,
    File,
    FileArchive,
    FileAudio,
    FileCode,
    FileImage,
    FileSpreadsheet,
    FileText,
    FileVideo,
    Folder,
    FolderInput,
    FolderOpen,
    FolderPlus,
    FolderTree,
    Hash,
    Info,
    LayoutGrid,
    Link,
    List,
    Minus,
    Pause,
    Play,
    QrCode,
    Save,
    TextCursor,
    Upload,
}

impl FxIconName {
    #[cfg(test)]
    pub(crate) const ALL: [FxIconName; 33] = [
        FxIconName::Archive,
        FxIconName::ArrowDown,
        FxIconName::ArrowUpDown,
        FxIconName::ChevronLeft,
        FxIconName::ChevronRight,
        FxIconName::CornerUpLeft,
        FxIconName::Download,
        FxIconName::ExternalLink,
        FxIconName::File,
        FxIconName::FileArchive,
        FxIconName::FileAudio,
        FxIconName::FileCode,
        FxIconName::FileImage,
        FxIconName::FileSpreadsheet,
        FxIconName::FileText,
        FxIconName::FileVideo,
        FxIconName::Folder,
        FxIconName::FolderInput,
        FxIconName::FolderOpen,
        FxIconName::FolderPlus,
        FxIconName::FolderTree,
        FxIconName::Hash,
        FxIconName::Info,
        FxIconName::LayoutGrid,
        FxIconName::Link,
        FxIconName::List,
        FxIconName::Minus,
        FxIconName::Pause,
        FxIconName::Play,
        FxIconName::QrCode,
        FxIconName::Save,
        FxIconName::TextCursor,
        FxIconName::Upload,
    ];

    pub(crate) fn paths(self) -> &'static [&'static str] {
        match self {
            FxIconName::Archive => &[
                "M3 3h18a1 1 0 0 1 1 1v3a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
                "M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8",
                "M10 12h4",
            ],
            FxIconName::ArrowDown => &["M12 5v14", "M19 12l-7 7-7-7"],
            FxIconName::ArrowUpDown => &[
                "m21 16-4 4-4-4",
                "M17 20V4",
                "M3 8l4-4 4 4",
                "M7 4v16",
            ],
            FxIconName::ChevronLeft => &["m15 18-6-6 6-6"],
            FxIconName::ChevronRight => &["m9 18 6-6-6-6"],
            FxIconName::CornerUpLeft => &[
                "M9 14 4 9l5-5",
                "M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5 5.5 5.5 0 0 1-5.5 5.5H11",
            ],
            FxIconName::Download => &[
                "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
                "M7 10l5 5 5-5",
                "M12 15V3",
            ],
            FxIconName::ExternalLink => &[
                "M15 3h6v6",
                "M10 14 21 3",
                "M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6",
            ],
            FxIconName::File => &[
                "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
                "M14 2v4a2 2 0 0 0 2 2h4",
            ],
            FxIconName::FileArchive => &[
                "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
                "M14 2v4a2 2 0 0 0 2 2h4",
                "M10 6h1",
                "M10 10h1",
                "M10 14h1",
                "M11 18h-1a1 1 0 0 1-1-1v-1h3v1a1 1 0 0 1-1 1",
            ],
            FxIconName::FileAudio => &[
                "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
                "M14 2v4a2 2 0 0 0 2 2h4",
                "M9 17v-4l6-1v4",
                "M7 17a2 2 0 1 0 4 0a2 2 0 1 0-4 0",
            ],
            FxIconName::FileCode => &[
                "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
                "M14 2v4a2 2 0 0 0 2 2h4",
                "M10 12l-2 2 2 2",
                "M14 16l2-2-2-2",
            ],
            FxIconName::FileImage => &[
                "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
                "M14 2v4a2 2 0 0 0 2 2h4",
                "M8 12a2 2 0 1 0 4 0a2 2 0 1 0-4 0",
                "m20 17-1.3-1.3a2 2 0 0 0-2.8 0L9 22",
            ],
            FxIconName::FileSpreadsheet => &[
                "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
                "M14 2v4a2 2 0 0 0 2 2h4",
                "M8 13h8",
                "M8 17h8",
                "M12 11v8",
            ],
            FxIconName::FileText => &[
                "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
                "M14 2v4a2 2 0 0 0 2 2h4",
                "M10 9H8",
                "M16 13H8",
                "M16 17H8",
            ],
            FxIconName::FileVideo => &[
                "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
                "M14 2v4a2 2 0 0 0 2 2h4",
                "M10 11l5 3-5 3Z",
            ],
            FxIconName::Folder => &[
                "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
            ],
            FxIconName::FolderInput => &[
                "M2 9V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-1",
                "M2 13h10",
                "M9 16l3-3-3-3",
            ],
            FxIconName::FolderOpen => &[
                "m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2",
            ],
            FxIconName::FolderPlus => &[
                "M12 10v6",
                "M9 13h6",
                "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
            ],
            FxIconName::FolderTree => &[
                "M20 10a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1h-2.5a1 1 0 0 1-.8-.4l-.9-1.2A1 1 0 0 0 15 3h-2a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z",
                "M20 21a1 1 0 0 0 1-1v-3a1 1 0 0 0-1-1h-2.9a1 1 0 0 1-.88-.55l-.42-.85a1 1 0 0 0-.92-.6H13a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z",
                "M3 5a2 2 0 0 0 2 2h3",
                "M3 3v13a2 2 0 0 0 2 2h3",
            ],
            FxIconName::Hash => &[
                "M4 9h16",
                "M4 15h16",
                "M10 3 8 21",
                "M16 3l-2 18",
            ],
            FxIconName::Info => &[
                "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0",
                "M12 16v-4",
                "M12 8h.01",
            ],
            FxIconName::LayoutGrid => &[
                "M4 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
                "M15 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
                "M4 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1z",
                "M15 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1z",
            ],
            FxIconName::Link => &[
                "M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71",
                "M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71",
            ],
            FxIconName::List => &[
                "M8 6h13",
                "M8 12h13",
                "M8 18h13",
                "M3 6h.01",
                "M3 12h.01",
                "M3 18h.01",
            ],
            FxIconName::Minus => &["M5 12h14"],
            FxIconName::Pause => &[
                "M15 4h2a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1h-2a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1z",
                "M7 4h2a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H7a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1z",
            ],
            FxIconName::Play => &["M6 3l14 9-14 9V3z"],
            FxIconName::QrCode => &[
                "M4 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
                "M15 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
                "M4 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1z",
                "M14 14h3v3h-3z",
                "M20 14v.01",
                "M14 20h.01",
                "M17 20h4v-3",
            ],
            FxIconName::Save => &[
                "M15.2 3a2 2 0 0 1 1.4.6l3.8 3.8a2 2 0 0 1 .6 1.4V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z",
                "M17 21v-7a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v7",
                "M7 3v4a1 1 0 0 0 1 1h7",
            ],
            FxIconName::TextCursor => &[
                "M17 22h-1a4 4 0 0 1-4-4V6a4 4 0 0 1 4-4h1",
                "M7 22h1a4 4 0 0 0 4-4v-1",
                "M7 2h1a4 4 0 0 1 4 4v1",
            ],
            FxIconName::Upload => &[
                "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
                "M17 8l-5-5-5 5",
                "M12 3v12",
            ],
        }
    }
}

/// Split a file name into `(stem, extension)` safely on UTF-8 char boundaries.
/// Recognizes compound tar archives (`.tar.zst`, `.tar.gz`, `.tar.xz`, `.tar.bz2`),
/// preserves leading-dot dotfiles (e.g. `.gitignore`), and never panics on non-ASCII names.
pub(crate) fn split_extension(name: &str) -> (&str, &str) {
    let lower = name.to_ascii_lowercase();
    for compound in [".tar.zst", ".tar.gz", ".tar.xz", ".tar.bz2"] {
        if lower.ends_with(compound) {
            if let Some(idx) = name.len().checked_sub(compound.len()) {
                if idx > 0 && name.is_char_boundary(idx) {
                    return (&name[..idx], &name[idx..]);
                }
            }
        }
    }
    if let Some(idx) = name.rfind('.') {
        if idx > 0 && idx + 1 < name.len() && name.is_char_boundary(idx) {
            return (&name[..idx], &name[idx..]);
        }
    }
    (name, "")
}

/// The longest text after a name's last dot that is still shown as an extension, dot not
/// counted (WO-LF).
const MAX_SHOWN_EXTENSION_CHARS: usize = 10;

/// True when a candidate extension label (without leading dots) looks like a real extension:
/// non-empty, no white space, and at most 10 characters.
pub(crate) fn is_shown_extension(ext_no_dot: &str) -> bool {
    !ext_no_dot.is_empty()
        && !ext_no_dot.chars().any(char::is_whitespace)
        && ext_no_dot.chars().count() <= MAX_SHOWN_EXTENSION_CHARS
}

/// Splits a file name for list rows, headers, and grid captions: the split is `split_extension`'s,
/// but the extension is kept only when the text after the last dot has no white space and is at
/// most 10 characters. Otherwise the whole name is the stem, so prose tails (".3 with the whole
/// team…") and long build suffixes are not dimmed as extensions or printed as fake file types.
pub(crate) fn split_display_name(name: &str) -> (&str, &str) {
    let (stem, ext) = split_extension(name);
    let last = ext.rsplit('.').next().unwrap_or_default();
    if ext.is_empty() || !is_shown_extension(last) {
        (name, "")
    } else {
        (stem, ext)
    }
}

/// Choose a neutral Lucide icon for a filesystem entry.
pub(crate) fn file_icon_for(name: &str, is_dir: bool) -> FxIconName {
    if is_dir {
        return FxIconName::Folder;
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".tar.gz")
        || lower.ends_with(".tar.zst")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".tar.bz2")
    {
        return FxIconName::FileArchive;
    }
    let ext = lower.rsplit('.').next().unwrap_or("");
    if ext == lower {
        return FxIconName::File;
    }
    match ext {
        "toml" | "conf" | "cfg" | "ini" | "json" | "yaml" | "yml" | "rs" | "ts" | "tsx" | "js"
        | "jsx" | "py" | "sh" | "bash" | "zsh" | "css" | "scss" | "html" | "htm" | "xml"
        | "sql" | "go" | "c" | "h" | "cpp" | "java" | "rb" | "php" | "nix" | "env" => {
            FxIconName::FileCode
        }
        "log" | "md" | "markdown" | "txt" | "srt" | "vtt" | "pdf" | "epub" | "rtf" | "doc"
        | "docx" => FxIconName::FileText,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "svg" | "bmp" | "ico" | "tif"
        | "tiff" => FxIconName::FileImage,
        "csv" | "tsv" | "xls" | "xlsx" | "ods" => FxIconName::FileSpreadsheet,
        "zip" | "tar" | "gz" | "tgz" | "zst" | "xz" | "bz2" | "7z" | "rar" | "iso" => {
            FxIconName::FileArchive
        }
        "mkv" | "mp4" | "webm" | "mov" | "avi" | "m4v" | "flv" => FxIconName::FileVideo,
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "opus" | "aac" | "wma" => FxIconName::FileAudio,
        _ => FxIconName::File,
    }
}

/// Decorative page-local Lucide stroke icon. Always hidden from assistive tech;
/// the enclosing control carries the accessible name.
#[component]
pub(crate) fn FxIcon(name: FxIconName, #[prop(optional, into)] class: String) -> impl IntoView {
    let class = if class.is_empty() {
        "af-icon".to_string()
    } else {
        format!("af-icon {class}")
    };
    view! {
        <svg
            class=class
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.75"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
            focusable="false"
        >
            {name.paths().iter().map(|d| view! { <path d=*d /> }).collect_view()}
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::{
        file_icon_for, is_shown_extension, split_display_name, split_extension, FxIconName,
    };

    #[test]
    fn every_fx_icon_has_valid_moveto_paths() {
        for icon in FxIconName::ALL {
            let paths = icon.paths();
            assert!(!paths.is_empty(), "{icon:?} has no paths");
            for d in paths {
                assert!(
                    d.starts_with('M') || d.starts_with('m'),
                    "{icon:?} path must start with a moveto: {d}"
                );
            }
        }
    }

    #[test]
    fn split_extension_handles_ascii_compound_dotfiles_and_non_ascii_names() {
        assert_eq!(
            split_extension("atlas-cluster-policy.toml"),
            ("atlas-cluster-policy", ".toml")
        );
        assert_eq!(
            split_extension("atlas-snapshot-20261125.tar.zst"),
            ("atlas-snapshot-20261125", ".tar.zst")
        );
        assert_eq!(split_extension(".gitignore"), (".gitignore", ""));
        assert_eq!(split_extension("README"), ("README", ""));
        assert_eq!(split_extension("trailing."), ("trailing.", ""));
        assert_eq!(split_extension("über.md"), ("über", ".md"));
        assert_eq!(split_extension("日本語.txt"), ("日本語", ".txt"));
        assert_eq!(split_extension("Amélie.tar.gz"), ("Amélie", ".tar.gz"));
        assert_eq!(split_extension("Amélie.TAR.GZ"), ("Amélie", ".TAR.GZ"));
        assert_eq!(split_extension("Amélie.mkv"), ("Amélie", ".mkv"));
        assert_eq!(split_extension("ü.tar"), ("ü", ".tar"));
        assert_eq!(split_extension("日本語"), ("日本語", ""));
        assert_eq!(split_extension(".日本語"), (".日本語", ""));
    }

    #[test]
    fn display_split_keeps_only_extensions_that_look_like_one() {
        // Ordinary names split as `split_extension` does.
        for (name, stem, ext) in [
            ("atlas-cluster-policy.toml", "atlas-cluster-policy", ".toml"),
            ("Amélie.tar.gz", "Amélie", ".tar.gz"),
            (
                "atlas-snapshot-20261125.tar.zst",
                "atlas-snapshot-20261125",
                ".tar.zst",
            ),
            ("日本語の議事録.md", "日本語の議事録", ".md"),
            (
                "Interstellar.Horizon.2025.2160p.HEVC.mkv",
                "Interstellar.Horizon.2025.2160p.HEVC",
                ".mkv",
            ),
            // Ten characters after the dot is still an extension.
            ("service.properties", "service", ".properties"),
            ("README", "README", ""),
            (".gitignore", ".gitignore", ""),
            ("trailing.", "trailing.", ""),
        ] {
            assert_eq!(split_display_name(name), (stem, ext), "{name}");
            assert_eq!(split_display_name(name), split_extension(name), "{name}");
        }
        // Text after the last dot with white space, or over 10 characters: no extension.
        for name in [
            "release-notes.v2.0.0-rc1+build.5c0ffee2026-12-03T10-11-00Z-linux-x86_64-musl-static-stripped-signed",
            "Meeting notes 12.3 with the whole team",
            "draft.final version",
            "tab.a\tb",
            "notes.abcdefghijk",
            "日本語.とても長い拡張子のような文字列です",
        ] {
            assert_eq!(split_display_name(name), (name, ""), "{name}");
        }
        assert_eq!(split_display_name("ws.a\u{3000}b"), ("ws.a\u{3000}b", ""));
        // Ten characters counted as characters, not bytes.
        assert_eq!(split_display_name("x.ääääääääää"), ("x", ".ääääääääää"));
        assert_eq!(split_display_name("x.äääääääääää"), ("x.äääääääääää", ""));
        assert!(is_shown_extension("toml"));
        assert!(!is_shown_extension("3 with the whole team"));
        assert!(!is_shown_extension("abcdefghijk"));
    }

    #[test]
    fn file_icon_classification_covers_common_and_non_ascii_types() {
        assert_eq!(file_icon_for("backups", true), FxIconName::Folder);
        assert_eq!(
            file_icon_for("atlas-cluster-policy.toml", false),
            FxIconName::FileCode
        );
        assert_eq!(
            file_icon_for("atlas-snapshot-20261125.tar.zst", false),
            FxIconName::FileArchive
        );
        assert_eq!(
            file_icon_for("network-topology-diagram.png", false),
            FxIconName::FileImage
        );
        assert_eq!(
            file_icon_for("storage-audit-2026-11.csv", false),
            FxIconName::FileSpreadsheet
        );
        assert_eq!(
            file_icon_for("jellyfin-transcode-trace.log", false),
            FxIconName::FileText
        );
        assert_eq!(file_icon_for("movie.mkv", false), FxIconName::FileVideo);
        assert_eq!(file_icon_for("track.flac", false), FxIconName::FileAudio);
        assert_eq!(file_icon_for("README", false), FxIconName::File);
        assert_eq!(file_icon_for("über.md", false), FxIconName::FileText);
        assert_eq!(file_icon_for("日本語.txt", false), FxIconName::FileText);
        assert_eq!(
            file_icon_for("Amélie.tar.gz", false),
            FxIconName::FileArchive
        );
    }
}
