//! Per-package update channels (Stable / Nightly).
//!
//! Every package has an implicit `stable` channel: the discovery and install
//! path AetherFlow has always used. A package may additionally declare a
//! `nightly` channel under `channels.nightly` in
//! `config/package_automation.json`. The admin's selection and the channel the
//! installed build came from are stored per package in the
//! `package_update_channels` table (af-db).
//!
//! Discovery uses the *selected* channel ([`package_for_discovery`]); probing
//! the installed build uses the *installed* channel
//! ([`package_for_installed_probe`]). The runner applies the channel it was
//! asked to install ([`apply_update_channel`]).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::Package;

/// The implicit channel every package has.
pub const UPDATE_CHANNEL_STABLE: &str = "stable";
/// The only non-stable channel a package may declare.
pub const UPDATE_CHANNEL_NIGHTLY: &str = "nightly";
/// Channels an admin can select, in display order.
pub const SELECTABLE_UPDATE_CHANNELS: [&str; 2] = [UPDATE_CHANNEL_STABLE, UPDATE_CHANNEL_NIGHTLY];

/// Version schemes a non-stable channel can publish. The scheme decides how two
/// builds of that channel are ordered and how `write_app_version` compares
/// receipts (exported to installers as `AF_VERSION_SCHEME`).
///
/// * `semver`   – SemVer 2.0 precedence, including numeric 4-part versions and
///   prerelease suffixes such as `-beta.2`, `-rc.1`, `-nightly.20261201`, `-b.2`.
/// * `pep440`   – PEP 440 precedence: `2026.12.0b7 < 2026.12.0`,
///   `5.2.0RC4 < 5.2.0`, `35.0.4rc3 < 35.0.4`, `.devN` before `aN`.
/// * `debian`   – dpkg `--compare-versions` ordering (`~` sorts low).
/// * `commit`   – a 40-character git commit SHA; any different commit is newer.
/// * `synthetic_commit` – `<semver>-<hex sha>` or `<semver>-<prerelease>.<hex>`
///   (e.g. `1.5.3-427f1df0…`, `0.0.0-master.a1b2c3d`): a higher base version is
///   newer; with an equal base, a different commit is newer.
/// * `date`     – date/build-stamp versions ordered with dpkg rules
///   (e.g. `2026121421+deb12`).
pub const VERSION_SCHEMES: [&str; 6] = [
    "semver",
    "pep440",
    "debian",
    "commit",
    "synthetic_commit",
    "date",
];

/// Discovery sources a channel spec may select via `update_source`.
///
/// Existing sources: `github` (releases; prereleases included when the
/// effective `update_channel` is not stable; honours `tag_pattern` and
/// `asset_pattern`), `git` (branch head; honours `update_branch`), `git_tags`
/// (prerelease tags included on non-stable channels).
/// New sources: `apt_remote` (remote APT `Packages` index; `update_repo_url`,
/// `apt_suite`, `apt_component`, `update_package`; `{distro}` and `{codename}`
/// placeholders come from `/etc/os-release`), `npm` (registry dist-tag;
/// `update_package`, `npm_dist_tag`), `oci` (registry tag's
/// `org.opencontainers.image.version` label; `update_repo_url` = image
/// reference without tag, `oci_tag`), `grafana` (grafana.com versions API,
/// `channels.nightly`), `gitea_nightly` (dl.gitea.com sigstore bundle commit),
/// `kasmvnc_preview` (KasmVNC S3 preview-builds index).
pub const CHANNEL_UPDATE_SOURCES: [&str; 10] = [
    "github",
    "git",
    "git_tags",
    "apt_remote",
    "npm",
    "oci",
    "grafana",
    "gitea_nightly",
    "kasmvnc_preview",
    "pypi",
];

/// A non-stable channel declared in `config/package_automation.json`.
///
/// Empty override fields inherit the package's stable automation values.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct PackageChannelSpec {
    /// UI label, e.g. `Nightly (develop branch)`.
    pub label: String,
    /// One short sentence shown under the selector.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_source: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_repo: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_repo_url: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_package: String,
    /// Discovery filter passed through as the package's `update_channel`.
    /// Empty means `nightly`.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_channel: String,
    /// `git` source: branch to track (`refs/heads/<branch>`). Empty = `HEAD`.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_branch: String,
    /// `github` source: regex a release `tag_name` must match.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub tag_pattern: String,
    /// `github` source: regex one release asset name must match. A named group
    /// `version` (`(?P<version>…)`) supplies the version instead of the tag.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub asset_pattern: String,
    /// `apt_remote` source: suite (may contain `{codename}`).
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub apt_suite: String,
    /// `apt_remote` source: component. Empty = flat repository whose index is
    /// `<update_repo_url>/<apt_suite>/Packages`.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub apt_component: String,
    /// `npm` source: dist-tag to read (never `latest`).
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub npm_dist_tag: String,
    /// `oci` source: tag to read.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub oci_tag: String,
    /// Replaces the stable `version_command` while this channel's build is
    /// installed. Empty = inherit.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub version_command: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub version_regex: String,
    /// One of [`VERSION_SCHEMES`].
    pub version_scheme: String,
    /// Whether this channel's versions order correctly against the stable
    /// channel's versions (e.g. `1.1.0-b.2 < 1.1.0`). When false (commit SHAs,
    /// date stamps, post-release builds), leaving the channel waits for a
    /// stable release newer than the one current at switch time.
    #[serde(default)]
    pub comparable_with_stable: bool,
    /// How to discover Stable releases while this channel's build is still
    /// installed and the admin has selected Stable again (leaving the
    /// channel). Needed when Stable's normal discovery reads host state that
    /// this channel's install replaced, such as local `apt-cache policy` while
    /// the nightly APT source or pin is still configured. `None` = Stable's
    /// normal discovery.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub leaving_stable_discovery: Option<LeavingStableDiscovery>,
}

/// Stable discovery used while leaving a channel; see
/// [`PackageChannelSpec::leaving_stable_discovery`] and
/// [`leaving_nightly_stable_discovery`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct LeavingStableDiscovery {
    /// One of [`LEAVING_STABLE_DISCOVERY_SOURCES`]:
    ///
    /// * `apt_remote` – the Stable repository's remote APT `Packages` index
    ///   (`update_repo_url`, `apt_suite`, `apt_component`, `update_package`;
    ///   `{distro}` / `{codename}` placeholders as for channel specs).
    /// * `apt` – the host's configured APT sources (`apt-cache madison`),
    ///   ignoring every entry served from `apt_exclude_origins`.
    pub update_source: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_repo_url: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub apt_suite: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub apt_component: String,
    /// APT package to read. Empty = the package's `update_package`.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_package: String,
    /// `apt` source: host names whose APT entries are ignored (the channel's
    /// own repository).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub apt_exclude_origins: Vec<String>,
}

/// Sources [`LeavingStableDiscovery::update_source`] may name.
pub const LEAVING_STABLE_DISCOVERY_SOURCES: [&str; 2] = ["apt_remote", "apt"];

impl LeavingStableDiscovery {
    pub fn validate(&self) -> Result<(), String> {
        match self.update_source.as_str() {
            "apt_remote" => {
                if !self.update_repo_url.trim().starts_with("https://") {
                    return Err(
                        "leaving_stable_discovery: apt_remote needs an https update_repo_url"
                            .to_string(),
                    );
                }
                if self.apt_suite.trim().is_empty() {
                    return Err("leaving_stable_discovery: apt_remote needs apt_suite".to_string());
                }
                if !self.apt_exclude_origins.is_empty() {
                    return Err(
                        "leaving_stable_discovery: apt_exclude_origins only applies to apt"
                            .to_string(),
                    );
                }
            }
            "apt" => {
                if self.apt_exclude_origins.is_empty() {
                    return Err(
                        "leaving_stable_discovery: apt needs apt_exclude_origins".to_string()
                    );
                }
                for origin in &self.apt_exclude_origins {
                    let valid = !origin.is_empty()
                        && origin.len() <= 253
                        && origin
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
                        && !origin.starts_with(['.', '-']);
                    if !valid {
                        return Err(format!(
                            "leaving_stable_discovery: invalid apt_exclude_origins entry '{origin}'"
                        ));
                    }
                }
                if !self.update_repo_url.is_empty()
                    || !self.apt_suite.is_empty()
                    || !self.apt_component.is_empty()
                {
                    return Err(
                        "leaving_stable_discovery: apt reads local sources; drop update_repo_url, apt_suite and apt_component"
                            .to_string(),
                    );
                }
            }
            other => {
                return Err(format!(
                    "leaving_stable_discovery: unknown update_source '{other}'"
                ))
            }
        }
        if self
            .update_package
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+')))
        {
            return Err(format!(
                "leaving_stable_discovery: invalid update_package '{}'",
                self.update_package
            ));
        }
        Ok(())
    }
}

impl PackageChannelSpec {
    /// The discovery filter this channel uses.
    pub fn effective_update_channel(&self) -> &str {
        let value = self.update_channel.trim();
        if value.is_empty() {
            UPDATE_CHANNEL_NIGHTLY
        } else {
            value
        }
    }

    /// Validates a declared channel. `channel_id` is its key in `channels`.
    pub fn validate(&self, channel_id: &str) -> Result<(), String> {
        if channel_id != UPDATE_CHANNEL_NIGHTLY {
            return Err(format!(
                "unsupported update channel '{channel_id}' (only 'nightly' may be declared)"
            ));
        }
        if self.label.trim().is_empty() {
            return Err("channel label must not be empty".to_string());
        }
        if !VERSION_SCHEMES.contains(&self.version_scheme.as_str()) {
            return Err(format!("unknown version_scheme '{}'", self.version_scheme));
        }
        if !self.update_source.is_empty()
            && !CHANNEL_UPDATE_SOURCES.contains(&self.update_source.as_str())
        {
            return Err(format!("unknown update_source '{}'", self.update_source));
        }
        if self.effective_update_channel() == UPDATE_CHANNEL_STABLE {
            return Err("a nightly channel must not use the stable discovery filter".to_string());
        }
        for (name, pattern) in [
            ("tag_pattern", &self.tag_pattern),
            ("asset_pattern", &self.asset_pattern),
        ] {
            if pattern.len() > 512 {
                return Err(format!("{name} is too long"));
            }
        }
        if self
            .update_branch
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')))
            || self.update_branch.contains("..")
            || self.update_branch.starts_with('-')
        {
            return Err(format!("invalid update_branch '{}'", self.update_branch));
        }
        if let Some(leaving) = &self.leaving_stable_discovery {
            leaving.validate()?;
        }
        Ok(())
    }
}

/// UI summary of one selectable channel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PackageChannelOption {
    /// `stable` or `nightly`.
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub description: String,
}

/// Normalizes a stored or requested channel id. Empty means `stable`.
pub fn normalize_selected_channel(channel: &str) -> Result<&'static str, String> {
    match channel.trim() {
        "" | UPDATE_CHANNEL_STABLE => Ok(UPDATE_CHANNEL_STABLE),
        UPDATE_CHANNEL_NIGHTLY => Ok(UPDATE_CHANNEL_NIGHTLY),
        other => Err(format!("unknown update channel '{other}'")),
    }
}

/// The options to offer for a package: empty when the package declares no
/// non-stable channel (the UI then hides the selector), otherwise `stable`
/// followed by the declared channels.
pub fn package_channel_options(
    channels: &BTreeMap<String, PackageChannelSpec>,
) -> Vec<PackageChannelOption> {
    let Some(nightly) = channels.get(UPDATE_CHANNEL_NIGHTLY) else {
        return Vec::new();
    };
    vec![
        PackageChannelOption {
            id: UPDATE_CHANNEL_STABLE.to_string(),
            label: "Stable".to_string(),
            description: String::new(),
        },
        PackageChannelOption {
            id: UPDATE_CHANNEL_NIGHTLY.to_string(),
            label: nightly.label.clone(),
            description: nightly.description.clone(),
        },
    ]
}

/// Rewrites `package`'s discovery and probe fields for `channel`.
///
/// `stable` leaves the stable automation values untouched. `nightly` requires a
/// declared spec and overlays every non-empty override field. Records the
/// applied channel in `package.selected_channel` and the spec in
/// `package.active_channel_spec`.
pub fn apply_update_channel(package: &mut Package, channel: &str) -> Result<(), String> {
    let channel = normalize_selected_channel(channel)?;
    if channel == UPDATE_CHANNEL_STABLE {
        package.selected_channel = UPDATE_CHANNEL_STABLE.to_string();
        package.active_channel_spec = None;
        return Ok(());
    }
    let spec = package
        .update_channels
        .get(channel)
        .cloned()
        .ok_or_else(|| {
            format!(
                "package '{}' has no '{channel}' update channel",
                package.name
            )
        })?;
    spec.validate(channel)?;
    if !spec.update_source.is_empty() {
        package.update_source = spec.update_source.clone();
    }
    if !spec.update_repo.is_empty() {
        package.update_repo = spec.update_repo.clone();
    }
    if !spec.update_repo_url.is_empty() {
        package.update_repo_url = spec.update_repo_url.clone();
    }
    if !spec.update_package.is_empty() {
        package.update_package = spec.update_package.clone();
    }
    if !spec.version_command.is_empty() {
        package.version_command = spec.version_command.clone();
    }
    if !spec.version_regex.is_empty() {
        package.version_regex = spec.version_regex.clone();
    }
    package.update_channel = spec.effective_update_channel().to_string();
    package.selected_channel = channel.to_string();
    package.active_channel_spec = Some(spec);
    Ok(())
}

/// A copy of `package` set up to discover the latest build of the channel the
/// admin selected (`package.selected_channel`). Falls back to stable when the
/// selection is unknown or no longer declared.
pub fn package_for_discovery(package: &Package) -> Package {
    let mut effective = package.clone();
    if apply_update_channel(&mut effective, &package.selected_channel).is_err() {
        effective = package.clone();
        let _ = apply_update_channel(&mut effective, UPDATE_CHANNEL_STABLE);
    }
    effective
}

/// A copy of `package` set up to probe the installed build, which came from
/// `package.installed_channel`. The copy's `selected_channel` names the
/// installed channel.
pub fn package_for_installed_probe(package: &Package) -> Package {
    let mut effective = package.clone();
    if apply_update_channel(&mut effective, &package.installed_channel).is_err() {
        effective = package.clone();
        let _ = apply_update_channel(&mut effective, UPDATE_CHANNEL_STABLE);
    }
    effective
}

/// The Stable discovery override for `package` while it is leaving Nightly:
/// Stable is selected, the installed build came from Nightly, and the Nightly
/// spec declares `leaving_stable_discovery`. Works on the stored package and on
/// [`package_for_discovery`]'s copy (which keeps `installed_channel`).
pub fn leaving_nightly_stable_discovery(package: &Package) -> Option<&LeavingStableDiscovery> {
    let selected = normalize_selected_channel(&package.selected_channel).ok()?;
    let installed = normalize_selected_channel(&package.installed_channel).ok()?;
    if selected != UPDATE_CHANNEL_STABLE || installed != UPDATE_CHANNEL_NIGHTLY {
        return None;
    }
    package
        .update_channels
        .get(UPDATE_CHANNEL_NIGHTLY)?
        .leaving_stable_discovery
        .as_ref()
}

/// Whether a lifecycle job for `selected` replaces a build that came from a
/// different channel. Callers pass `installed_channel` only for installed
/// packages; an unknown installed channel counts as stable.
pub fn is_channel_switch(installed_channel: &str, selected: &str) -> bool {
    let installed = normalize_selected_channel(installed_channel).unwrap_or(UPDATE_CHANNEL_STABLE);
    let selected = normalize_selected_channel(selected).unwrap_or(UPDATE_CHANNEL_STABLE);
    installed != selected
}

/// Validates every declared channel of a catalog's automation entries.
pub fn validate_package_channels(
    package_name: &str,
    channels: &BTreeMap<String, PackageChannelSpec>,
) -> Result<(), String> {
    for (id, spec) in channels {
        spec.validate(id)
            .map_err(|error| format!("{package_name}: channels.{id}: {error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nightly_spec() -> PackageChannelSpec {
        PackageChannelSpec {
            label: "Nightly (develop branch)".to_string(),
            update_source: "git".to_string(),
            update_repo_url: "https://github.com/example/app.git".to_string(),
            update_branch: "develop".to_string(),
            version_scheme: "commit".to_string(),
            ..PackageChannelSpec::default()
        }
    }

    fn package() -> Package {
        let mut channels = BTreeMap::new();
        channels.insert(UPDATE_CHANNEL_NIGHTLY.to_string(), nightly_spec());
        Package {
            name: "example".to_string(),
            update_source: "github".to_string(),
            update_repo: "example/app".to_string(),
            update_channels: channels,
            ..Package::default()
        }
    }

    #[test]
    fn stable_leaves_automation_untouched() {
        let mut pkg = package();
        apply_update_channel(&mut pkg, "stable").unwrap();
        assert_eq!(pkg.update_source, "github");
        assert_eq!(pkg.update_channel, "");
        assert_eq!(pkg.selected_channel, "stable");
        assert!(pkg.active_channel_spec.is_none());
    }

    #[test]
    fn nightly_overlays_declared_overrides() {
        let mut pkg = package();
        apply_update_channel(&mut pkg, "nightly").unwrap();
        assert_eq!(pkg.update_source, "git");
        assert_eq!(pkg.update_repo, "example/app");
        assert_eq!(pkg.update_repo_url, "https://github.com/example/app.git");
        assert_eq!(pkg.update_channel, "nightly");
        assert_eq!(pkg.selected_channel, "nightly");
        assert_eq!(
            pkg.active_channel_spec
                .as_ref()
                .map(|s| s.update_branch.as_str()),
            Some("develop")
        );
    }

    #[test]
    fn undeclared_or_unknown_channels_are_rejected() {
        let mut pkg = package();
        pkg.update_channels.clear();
        assert!(apply_update_channel(&mut pkg, "nightly").is_err());
        assert!(apply_update_channel(&mut package(), "beta").is_err());
    }

    #[test]
    fn discovery_and_probe_use_their_own_channel() {
        let mut pkg = package();
        pkg.selected_channel = "nightly".to_string();
        pkg.installed_channel = "stable".to_string();
        assert_eq!(package_for_discovery(&pkg).update_source, "git");
        assert_eq!(package_for_installed_probe(&pkg).update_source, "github");
        pkg.selected_channel = "removed-channel".to_string();
        assert_eq!(package_for_discovery(&pkg).update_source, "github");
    }

    #[test]
    fn options_are_empty_without_a_nightly_channel() {
        assert!(package_channel_options(&BTreeMap::new()).is_empty());
        let options = package_channel_options(&package().update_channels);
        assert_eq!(options.len(), 2);
        assert_eq!(options[0].id, "stable");
        assert_eq!(options[1].label, "Nightly (develop branch)");
    }

    #[test]
    fn validation_rejects_bad_specs() {
        let mut spec = nightly_spec();
        assert!(spec.validate("nightly").is_ok());
        assert!(spec.validate("beta").is_err());
        spec.version_scheme = "calver".to_string();
        assert!(spec.validate("nightly").is_err());
        let mut spec = nightly_spec();
        spec.update_branch = "--upload-pack=evil".to_string();
        assert!(spec.validate("nightly").is_err());
        let mut spec = nightly_spec();
        spec.update_channel = "stable".to_string();
        assert!(spec.validate("nightly").is_err());
    }

    #[test]
    fn leaving_stable_discovery_applies_only_while_leaving_nightly() {
        let mut pkg = package();
        pkg.update_channels
            .get_mut(UPDATE_CHANNEL_NIGHTLY)
            .unwrap()
            .leaving_stable_discovery = Some(LeavingStableDiscovery {
            update_source: "apt_remote".to_string(),
            update_repo_url: "https://repo.example.org/{distro}".to_string(),
            apt_suite: "{codename}".to_string(),
            apt_component: "main".to_string(),
            ..LeavingStableDiscovery::default()
        });
        for (selected, installed, applies) in [
            ("stable", "nightly", true),
            ("", "nightly", true),
            ("stable", "stable", false),
            ("stable", "", false),
            ("nightly", "nightly", false),
            ("nightly", "stable", false),
        ] {
            pkg.selected_channel = selected.to_string();
            pkg.installed_channel = installed.to_string();
            assert_eq!(
                leaving_nightly_stable_discovery(&pkg).is_some(),
                applies,
                "selected={selected:?} installed={installed:?}"
            );
            // The discovery copy keeps the installed channel.
            assert_eq!(
                leaving_nightly_stable_discovery(&package_for_discovery(&pkg)).is_some(),
                applies,
                "discovery copy: selected={selected:?} installed={installed:?}"
            );
        }
        pkg.update_channels.clear();
        pkg.selected_channel = "stable".to_string();
        pkg.installed_channel = "nightly".to_string();
        assert!(leaving_nightly_stable_discovery(&pkg).is_none());
    }

    #[test]
    fn leaving_stable_discovery_validation() {
        let mut spec = nightly_spec();
        spec.leaving_stable_discovery = Some(LeavingStableDiscovery {
            update_source: "apt".to_string(),
            apt_exclude_origins: vec!["repository.netdata.cloud".to_string()],
            ..LeavingStableDiscovery::default()
        });
        assert!(spec.validate("nightly").is_ok());
        for bad in [
            LeavingStableDiscovery {
                update_source: "github".to_string(),
                ..LeavingStableDiscovery::default()
            },
            LeavingStableDiscovery {
                update_source: "apt".to_string(),
                ..LeavingStableDiscovery::default()
            },
            LeavingStableDiscovery {
                update_source: "apt".to_string(),
                apt_exclude_origins: vec!["evil host".to_string()],
                ..LeavingStableDiscovery::default()
            },
            LeavingStableDiscovery {
                update_source: "apt_remote".to_string(),
                update_repo_url: "http://insecure.example.org".to_string(),
                apt_suite: "stable".to_string(),
                ..LeavingStableDiscovery::default()
            },
            LeavingStableDiscovery {
                update_source: "apt_remote".to_string(),
                update_repo_url: "https://apt.example.org".to_string(),
                ..LeavingStableDiscovery::default()
            },
        ] {
            spec.leaving_stable_discovery = Some(bad.clone());
            assert!(spec.validate("nightly").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn channel_switch_treats_unknown_as_stable() {
        assert!(!is_channel_switch("", "stable"));
        assert!(is_channel_switch("", "nightly"));
        assert!(is_channel_switch("nightly", "stable"));
        assert!(!is_channel_switch("nightly", "nightly"));
    }
}
