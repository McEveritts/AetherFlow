//! Shared multi-app AF-Transcoder registry and wire types.
//!
//! Pure, dependency-light module shared by backend crates and the WASM frontend.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// System group granting least-privilege access to `/run/aetherflow-transcode`
/// and `/etc/aetherflow-transcode/transcode.env`.
pub const TRANSCODE_ACCESS_GROUP: &str = "af-transcode";

/// Dedicated system user used by `af-transcode-worker.service` on worker hosts
/// that do not have the `jellyfin` account installed.
pub const TRANSCODE_WORKER_FALLBACK_USER: &str = "af-transcode";

/// Registered client application supported by AF-Transcoder offloading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscodeAppId {
    Jellyfin,
    Silo,
}

/// Error returned when parsing a [`TranscodeAppId`] from an unrecognized string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseTranscodeAppIdError(String);

impl fmt::Display for ParseTranscodeAppIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown transcode app id: '{}'", self.0)
    }
}

impl std::error::Error for ParseTranscodeAppIdError {}

impl TranscodeAppId {
    /// Every registered transcode client app in canonical display/inspection order.
    pub const ALL: [TranscodeAppId; 2] = [TranscodeAppId::Jellyfin, TranscodeAppId::Silo];

    /// Canonical snake_case identifier (`"jellyfin"` | `"silo"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Jellyfin => "jellyfin",
            Self::Silo => "silo",
        }
    }

    /// Parses a canonical app identifier (`"jellyfin"` or `"silo"`).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "jellyfin" => Some(Self::Jellyfin),
            "silo" => Some(Self::Silo),
            _ => None,
        }
    }

    /// Returns the static descriptor for this app.
    pub const fn descriptor(self) -> &'static TranscodeAppDescriptor {
        match self {
            Self::Jellyfin => &JELLYFIN_DESCRIPTOR,
            Self::Silo => &SILO_DESCRIPTOR,
        }
    }
}

impl fmt::Display for TranscodeAppId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TranscodeAppId {
    type Err = ParseTranscodeAppIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| ParseTranscodeAppIdError(s.to_string()))
    }
}

/// How an app's systemd drop-in injects the AF-Transcoder ffmpeg shim path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShimWiring {
    JellyfinFfmpegOpt,
    SiloFfmpegPathEnv,
}

/// Static metadata describing a registered AF-Transcoder client application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranscodeAppDescriptor {
    pub id: TranscodeAppId,
    pub display_name: &'static str,
    pub service_unit: &'static str,
    pub service_user: &'static str,
    pub service_group: &'static str,
    pub cache_root: &'static str,
    pub default_transcode_dir: &'static str,
    pub default_tmp_dir: &'static str,
    pub shim_wiring: ShimWiring,
    pub app_env_file: Option<&'static str>,
    pub ffmpeg_env_var: &'static str,
    pub default_real_ffmpeg: &'static str,
}

static JELLYFIN_DESCRIPTOR: TranscodeAppDescriptor = TranscodeAppDescriptor {
    id: TranscodeAppId::Jellyfin,
    display_name: "Jellyfin",
    service_unit: "jellyfin.service",
    service_user: "jellyfin",
    service_group: "jellyfin",
    cache_root: "/var/cache/jellyfin",
    default_transcode_dir: "/var/cache/jellyfin/transcodes",
    default_tmp_dir: "/var/cache/jellyfin/af-tmp",
    shim_wiring: ShimWiring::JellyfinFfmpegOpt,
    app_env_file: None,
    ffmpeg_env_var: "JELLYFIN_FFMPEG",
    default_real_ffmpeg: "/usr/lib/jellyfin-ffmpeg/ffmpeg",
};

static SILO_DESCRIPTOR: TranscodeAppDescriptor = TranscodeAppDescriptor {
    id: TranscodeAppId::Silo,
    display_name: "Silo",
    service_unit: "af-silo.service",
    service_user: "silo",
    service_group: "silo",
    cache_root: "/var/cache/silo",
    default_transcode_dir: "/var/cache/silo/transcode",
    default_tmp_dir: "/var/cache/silo/af-tmp",
    shim_wiring: ShimWiring::SiloFfmpegPathEnv,
    app_env_file: Some("/etc/silo/silo.env"),
    ffmpeg_env_var: "SILO_FFMPEG_PATH",
    default_real_ffmpeg: "/usr/lib/jellyfin-ffmpeg/ffmpeg",
};

/// Returns an iterator over all registered app descriptors in [`TranscodeAppId::ALL`] order.
pub fn descriptors() -> impl Iterator<Item = &'static TranscodeAppDescriptor> {
    TranscodeAppId::ALL.iter().map(|id| id.descriptor())
}

/// App whose canonical `cache_root` equals `path` or is a path-component prefix of it
/// (no `..` components, absolute paths only).
pub fn app_for_path(path: &str) -> Option<TranscodeAppId> {
    if !path.starts_with('/') || path.contains('\0') {
        return None;
    }
    if path.split('/').any(|seg| seg == "..") {
        return None;
    }
    for desc in descriptors() {
        let mut path_segs = path.split('/').filter(|seg| !seg.is_empty() && *seg != ".");
        let mut root_segs = desc.cache_root.split('/').filter(|seg| !seg.is_empty());
        let matched = loop {
            match (root_segs.next(), path_segs.next()) {
                (None, _) => break true,
                (Some(r), Some(p)) if r == p => continue,
                _ => break false,
            }
        };
        if matched {
            return Some(desc.id);
        }
    }
    None
}

/// One per-app directory export entry with its `all_squash` UID/GID identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscodeExportEntry {
    pub path: String,
    pub uid: u32,
    pub gid: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcode_app_id_serde_and_parse_roundtrip() {
        assert_eq!(
            TranscodeAppId::ALL,
            [TranscodeAppId::Jellyfin, TranscodeAppId::Silo]
        );

        for app in TranscodeAppId::ALL {
            let s = app.as_str();
            assert_eq!(app.to_string(), s);
            assert_eq!(TranscodeAppId::parse(s), Some(app));
            assert_eq!(s.parse::<TranscodeAppId>(), Ok(app));

            let json = serde_json::to_string(&app).expect("serialize TranscodeAppId");
            assert_eq!(json, format!("\"{s}\""));
            let back: TranscodeAppId =
                serde_json::from_str(&json).expect("deserialize TranscodeAppId");
            assert_eq!(back, app);
        }

        for invalid in [
            "",
            "Jellyfin",
            "SILO",
            "af-silo",
            " jellyfin",
            "silo ",
            "plex",
            "emby",
        ] {
            assert_eq!(TranscodeAppId::parse(invalid), None);
            assert!(invalid.parse::<TranscodeAppId>().is_err());
            let json = serde_json::to_string(invalid).unwrap();
            assert!(serde_json::from_str::<TranscodeAppId>(&json).is_err());
        }
    }

    #[test]
    fn shim_wiring_and_export_entry_serde_roundtrip() {
        let jf_json = serde_json::to_string(&ShimWiring::JellyfinFfmpegOpt).unwrap();
        assert_eq!(jf_json, "\"jellyfin_ffmpeg_opt\"");
        assert_eq!(
            serde_json::from_str::<ShimWiring>(&jf_json).unwrap(),
            ShimWiring::JellyfinFfmpegOpt
        );

        let silo_json = serde_json::to_string(&ShimWiring::SiloFfmpegPathEnv).unwrap();
        assert_eq!(silo_json, "\"silo_ffmpeg_path_env\"");
        assert_eq!(
            serde_json::from_str::<ShimWiring>(&silo_json).unwrap(),
            ShimWiring::SiloFfmpegPathEnv
        );

        let entry = TranscodeExportEntry {
            path: "/var/cache/silo/transcode".to_string(),
            uid: 109,
            gid: 115,
        };
        let encoded = serde_json::to_string(&entry).unwrap();
        let decoded: TranscodeExportEntry = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, entry);
    }

    #[test]
    fn descriptors_match_charter_contract() {
        assert_eq!(TRANSCODE_ACCESS_GROUP, "af-transcode");
        assert_eq!(TRANSCODE_WORKER_FALLBACK_USER, "af-transcode");

        let all: Vec<_> = descriptors().collect();
        assert_eq!(all.len(), 2);

        let jf = TranscodeAppId::Jellyfin.descriptor();
        assert_eq!(all[0], jf);
        assert_eq!(jf.id, TranscodeAppId::Jellyfin);
        assert_eq!(jf.display_name, "Jellyfin");
        assert_eq!(jf.service_unit, "jellyfin.service");
        assert_eq!(jf.service_user, "jellyfin");
        assert_eq!(jf.service_group, "jellyfin");
        assert_eq!(jf.cache_root, "/var/cache/jellyfin");
        assert_eq!(jf.default_transcode_dir, "/var/cache/jellyfin/transcodes");
        assert_eq!(jf.default_tmp_dir, "/var/cache/jellyfin/af-tmp");
        assert_eq!(jf.shim_wiring, ShimWiring::JellyfinFfmpegOpt);
        assert_eq!(jf.app_env_file, None);
        assert_eq!(jf.ffmpeg_env_var, "JELLYFIN_FFMPEG");
        assert_eq!(jf.default_real_ffmpeg, "/usr/lib/jellyfin-ffmpeg/ffmpeg");

        let silo = TranscodeAppId::Silo.descriptor();
        assert_eq!(all[1], silo);
        assert_eq!(silo.id, TranscodeAppId::Silo);
        assert_eq!(silo.display_name, "Silo");
        assert_eq!(silo.service_unit, "af-silo.service");
        assert_eq!(silo.service_user, "silo");
        assert_eq!(silo.service_group, "silo");
        assert_eq!(silo.cache_root, "/var/cache/silo");
        assert_eq!(silo.default_transcode_dir, "/var/cache/silo/transcode");
        assert_eq!(silo.default_tmp_dir, "/var/cache/silo/af-tmp");
        assert_eq!(silo.shim_wiring, ShimWiring::SiloFfmpegPathEnv);
        assert_eq!(silo.app_env_file, Some("/etc/silo/silo.env"));
        assert_eq!(silo.ffmpeg_env_var, "SILO_FFMPEG_PATH");
        assert_eq!(silo.default_real_ffmpeg, "/usr/lib/jellyfin-ffmpeg/ffmpeg");
    }

    #[test]
    fn app_for_path_matches_exact_and_descendants_with_trailing_slash() {
        assert_eq!(
            app_for_path("/var/cache/jellyfin"),
            Some(TranscodeAppId::Jellyfin)
        );
        assert_eq!(
            app_for_path("/var/cache/jellyfin/"),
            Some(TranscodeAppId::Jellyfin)
        );
        assert_eq!(
            app_for_path("/var/cache/jellyfin/transcodes"),
            Some(TranscodeAppId::Jellyfin)
        );
        assert_eq!(
            app_for_path("/var/cache/jellyfin/transcodes/"),
            Some(TranscodeAppId::Jellyfin)
        );
        assert_eq!(
            app_for_path("/var/cache/jellyfin/af-tmp/seg001.ts"),
            Some(TranscodeAppId::Jellyfin)
        );

        assert_eq!(app_for_path("/var/cache/silo"), Some(TranscodeAppId::Silo));
        assert_eq!(app_for_path("/var/cache/silo/"), Some(TranscodeAppId::Silo));
        assert_eq!(
            app_for_path("/var/cache/silo/transcode"),
            Some(TranscodeAppId::Silo)
        );
        assert_eq!(
            app_for_path("/var/cache/silo/transcode/"),
            Some(TranscodeAppId::Silo)
        );
        assert_eq!(
            app_for_path("/var/cache/silo/af-tmp/foo..bar.ts"),
            Some(TranscodeAppId::Silo)
        );
        assert_eq!(
            app_for_path("/var/cache/silo/./transcode//seg.m4s"),
            Some(TranscodeAppId::Silo)
        );
    }

    #[test]
    fn app_for_path_rejects_prefix_non_component_relative_and_parent_traversal() {
        // String-prefix but not path-component prefix
        assert_eq!(app_for_path("/var/cache/silox"), None);
        assert_eq!(app_for_path("/var/cache/silox/transcode"), None);
        assert_eq!(app_for_path("/var/cache/jellyfin2"), None);
        assert_eq!(app_for_path("/var/cache/jellyfin-backup/transcodes"), None);

        // Ancestors and unrelated paths
        assert_eq!(app_for_path(""), None);
        assert_eq!(app_for_path("/"), None);
        assert_eq!(app_for_path("/var/cache"), None);
        assert_eq!(app_for_path("/var/cache/"), None);
        assert_eq!(app_for_path("/tmp/silo"), None);

        // Relative paths
        assert_eq!(app_for_path("var/cache/silo"), None);
        assert_eq!(app_for_path("var/cache/silo/transcode"), None);
        assert_eq!(app_for_path("./var/cache/jellyfin"), None);
        assert_eq!(app_for_path("../var/cache/silo"), None);

        // Parent-dir traversal anywhere in path
        assert_eq!(app_for_path("/var/cache/silo/.."), None);
        assert_eq!(app_for_path("/var/cache/silo/../jellyfin"), None);
        assert_eq!(app_for_path("/var/cache/silo/transcode/.."), None);
        assert_eq!(
            app_for_path("/var/cache/silo/transcode/../../etc/passwd"),
            None
        );
        assert_eq!(app_for_path("/var/cache/other/../silo/transcode"), None);

        // NUL bytes
        assert_eq!(app_for_path("/var/cache/silo\0/transcode"), None);
    }
}
