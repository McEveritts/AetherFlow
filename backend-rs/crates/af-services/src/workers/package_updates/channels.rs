//! Update-offer rules across update channels (Stable / Nightly).
//!
//! The update checker discovers the latest build of the *selected* channel and
//! probes the build that is *installed* (which may come from the other
//! channel). [`channel_update_decision`] decides whether that pair is an
//! update the admin should be offered. AetherFlow never offers a downgrade:
//!
//! * Same channel: the channel's own ordering decides.
//! * Stable -> Nightly: offered when the nightly build is newer, or always when
//!   the two channels' versions do not order against each other.
//! * Nightly -> Stable: offered only when the stable build is newer. When the
//!   versions do not order against each other, the first stable release seen
//!   after the switch becomes the *floor* and only a newer stable release is
//!   offered.

use af_models::{PackageChannelSpec, UPDATE_CHANNEL_NIGHTLY, UPDATE_CHANNEL_STABLE};

use super::versioning::{compare_debian_versions_str, is_remote_version_newer_for_source};

/// Inputs to [`channel_update_decision`].
#[derive(Debug, Clone, Copy)]
pub struct ChannelUpdateInput<'a> {
    pub installed_version: &'a str,
    pub latest_version: &'a str,
    /// `update_source` of the discovery package (the selected channel's).
    pub update_source: &'a str,
    /// `stable` or `nightly` (empty = stable).
    pub selected_channel: &'a str,
    /// Channel the installed build came from (empty = stable).
    pub installed_channel: &'a str,
    /// The package's declared nightly channel, if any.
    pub nightly: Option<&'a PackageChannelSpec>,
    /// Stored stable floor (see module docs).
    pub stable_floor: Option<&'a str>,
}

/// What to do with the stored stable floor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FloorChange {
    Keep,
    Set(String),
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelUpdateDecision {
    pub update_available: bool,
    pub floor: FloorChange,
}

fn channel_or_stable(channel: &str) -> &str {
    if channel.trim() == UPDATE_CHANNEL_NIGHTLY {
        UPDATE_CHANNEL_NIGHTLY
    } else {
        UPDATE_CHANNEL_STABLE
    }
}

/// Decides whether `latest_version` is an update for `installed_version`.
pub fn channel_update_decision(input: ChannelUpdateInput<'_>) -> ChannelUpdateDecision {
    let installed = input.installed_version.trim();
    let latest = input.latest_version.trim();
    let mut selected = channel_or_stable(input.selected_channel);
    let mut installed_channel = channel_or_stable(input.installed_channel);
    if input.nightly.is_none() {
        // The catalog no longer declares a nightly channel: behave as stable.
        selected = UPDATE_CHANNEL_STABLE;
        installed_channel = UPDATE_CHANNEL_STABLE;
    }
    if installed.is_empty() || latest.is_empty() {
        return ChannelUpdateDecision {
            update_available: false,
            floor: FloorChange::Keep,
        };
    }

    match (installed_channel, selected, input.nightly) {
        (UPDATE_CHANNEL_NIGHTLY, UPDATE_CHANNEL_NIGHTLY, Some(spec)) => ChannelUpdateDecision {
            update_available: is_newer_for_scheme(
                installed,
                latest,
                &spec.version_scheme,
                input.update_source,
            ),
            floor: FloorChange::Clear,
        },
        (UPDATE_CHANNEL_STABLE, UPDATE_CHANNEL_NIGHTLY, Some(spec)) => {
            let update_available = if spec.comparable_with_stable {
                is_newer_for_scheme(installed, latest, &spec.version_scheme, input.update_source)
            } else {
                !same_version(installed, latest)
            };
            ChannelUpdateDecision {
                update_available,
                floor: FloorChange::Clear,
            }
        }
        (UPDATE_CHANNEL_NIGHTLY, UPDATE_CHANNEL_STABLE, Some(spec)) => {
            if spec.comparable_with_stable {
                return ChannelUpdateDecision {
                    update_available: is_newer_for_scheme(
                        installed,
                        latest,
                        &spec.version_scheme,
                        input.update_source,
                    ),
                    floor: FloorChange::Keep,
                };
            }
            match input.stable_floor.map(str::trim).filter(|f| !f.is_empty()) {
                None => ChannelUpdateDecision {
                    update_available: false,
                    floor: FloorChange::Set(latest.to_string()),
                },
                Some(floor) => ChannelUpdateDecision {
                    update_available: is_remote_version_newer_for_source(
                        floor,
                        latest,
                        input.update_source,
                    ),
                    floor: FloorChange::Keep,
                },
            }
        }
        _ => ChannelUpdateDecision {
            update_available: is_remote_version_newer_for_source(
                installed,
                latest,
                input.update_source,
            ),
            floor: FloorChange::Clear,
        },
    }
}

fn same_version(a: &str, b: &str) -> bool {
    let a = af_release::lifecycle::normalize_version(a);
    let b = af_release::lifecycle::normalize_version(b);
    a.eq_ignore_ascii_case(b)
        || (is_hex(a) && is_hex(b) && af_release::lifecycle::commits_match_prefix(a, b, true))
        || af_release::lifecycle::package_version_matches_target("gitea", a, b)
}

fn is_hex(value: &str) -> bool {
    (7..=40).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether `remote` is newer than `local` under a channel's version scheme
/// (see `af_models::VERSION_SCHEMES`).
pub fn is_newer_for_scheme(local: &str, remote: &str, scheme: &str, update_source: &str) -> bool {
    let local = local.trim();
    let remote = remote.trim();
    if remote.is_empty() || same_version(local, remote) {
        return false;
    }
    match scheme {
        "commit" => true,
        "synthetic_commit" => is_remote_version_newer_for_source(local, remote, "git"),
        "debian" | "date" => compare_debian_versions_str(local, remote) == std::cmp::Ordering::Less,
        "pep440" => {
            af_release::lifecycle::compare_versions(local, remote) == std::cmp::Ordering::Less
        }
        _ => {
            let source = if update_source.trim().is_empty()
                || update_source == "apt_remote"
                || update_source == "grafana"
            {
                "github"
            } else {
                update_source
            };
            is_remote_version_newer_for_source(local, remote, source)
        }
    }
}

/// Rewrites a PEP 440 / compact prerelease (`2026.12.0b7`, `5.2.0RC4`,
/// `35.0.4rc3`, `0.5.0b3.dev102`, `0.5.0.dev1`) into SemVer prerelease form
/// (`2026.12.0-b.7`) so SemVer precedence orders it before the final release.
pub fn pep440_as_semver(version: &str) -> String {
    let version = version.trim().trim_start_matches(['v', 'V']);
    let lower = version.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut split = None;
    for (index, window) in bytes.windows(2).enumerate() {
        if (window[0].is_ascii_digit() || window[0] == b'.') && window[1].is_ascii_alphabetic() {
            split = Some(if window[0] == b'.' { index } else { index + 1 });
            break;
        }
    }
    let Some(split) = split else {
        return version.to_string();
    };
    let (release, rest) = lower.split_at(split);
    if release.contains('-') {
        return version.to_string();
    }
    let rest = rest.trim_start_matches(['-', '.']);
    let (label, tail) = rest
        .find(|c: char| c.is_ascii_digit())
        .map(|at| rest.split_at(at))
        .unwrap_or((rest, ""));
    let label = match label.trim_end_matches(['.', '-', '_']) {
        "a" | "alpha" => "a",
        "b" | "beta" => "b",
        "c" | "rc" | "pre" | "preview" => "rc",
        "dev" => "dev",
        _ => return version.to_string(),
    };
    let tail = tail.replace(['_', '-'], ".");
    format!("{release}-{label}.{}", tail.trim_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(scheme: &str, comparable: bool) -> PackageChannelSpec {
        PackageChannelSpec {
            label: "Nightly".to_string(),
            version_scheme: scheme.to_string(),
            comparable_with_stable: comparable,
            ..PackageChannelSpec::default()
        }
    }

    fn decide(
        installed: &str,
        latest: &str,
        selected: &str,
        installed_channel: &str,
        nightly: &PackageChannelSpec,
        floor: Option<&str>,
    ) -> ChannelUpdateDecision {
        channel_update_decision(ChannelUpdateInput {
            installed_version: installed,
            latest_version: latest,
            update_source: "github",
            selected_channel: selected,
            installed_channel,
            nightly: Some(nightly),
            stable_floor: floor,
        })
    }

    #[test]
    fn stable_to_nightly_comparable_waits_for_a_newer_build() {
        let s = spec("semver", true);
        assert!(decide("1.0.2", "1.1.0-b.2", "nightly", "stable", &s, None).update_available);
        assert!(!decide("1.2.0", "1.1.0-b.2", "nightly", "stable", &s, None).update_available);
    }

    #[test]
    fn stable_to_nightly_incomparable_is_always_offered() {
        let s = spec("commit", false);
        let sha = "f7c27c70b94841143443fa97562c27c0376e32b1";
        assert!(decide("0.34.1", sha, "nightly", "stable", &s, None).update_available);
    }

    #[test]
    fn nightly_to_stable_never_downgrades_comparable_versions() {
        let s = spec("semver", true);
        assert!(!decide("1.1.0-b.2", "1.0.2", "stable", "nightly", &s, None).update_available);
        assert!(decide("1.1.0-b.2", "1.1.0", "stable", "nightly", &s, None).update_available);
    }

    #[test]
    fn nightly_to_stable_incomparable_uses_the_floor() {
        let s = spec("commit", false);
        let sha = "f7c27c70b94841143443fa97562c27c0376e32b1";
        let first = decide(sha, "0.34.1", "stable", "nightly", &s, None);
        assert!(!first.update_available);
        assert_eq!(first.floor, FloorChange::Set("0.34.1".to_string()));
        assert!(!decide(sha, "0.34.1", "stable", "nightly", &s, Some("0.34.1")).update_available);
        assert!(decide(sha, "0.35.0", "stable", "nightly", &s, Some("0.34.1")).update_available);
    }

    #[test]
    fn nightly_commits_update_when_they_change() {
        let s = spec("commit", false);
        let a = "f7c27c70b94841143443fa97562c27c0376e32b1";
        let b = "0abc27c70b94841143443fa97562c27c0376e32b";
        assert!(decide(a, b, "nightly", "nightly", &s, None).update_available);
        assert!(!decide(a, a, "nightly", "nightly", &s, None).update_available);
    }

    #[test]
    fn pep440_prereleases_sort_before_the_final_release() {
        assert_eq!(pep440_as_semver("2026.12.0b7"), "2026.12.0-b.7");
        assert_eq!(pep440_as_semver("5.2.0RC4"), "5.2.0-rc.4");
        assert_eq!(pep440_as_semver("35.0.4rc3"), "35.0.4-rc.3");
        assert_eq!(pep440_as_semver("5.2.0Beta2"), "5.2.0-b.2");
        assert!(is_newer_for_scheme(
            "35.0.4rc3",
            "35.0.4",
            "pep440",
            "github"
        ));
        assert!(!is_newer_for_scheme(
            "35.0.4",
            "35.0.4rc3",
            "pep440",
            "github"
        ));
        assert!(is_newer_for_scheme(
            "5.2.0Beta2",
            "5.2.0RC4",
            "pep440",
            "github"
        ));
    }

    #[test]
    fn catalog_channel_specs_are_valid() {
        let catalog: std::collections::BTreeMap<String, af_models::PackageAutomation> =
            serde_json::from_str(crate::EMBEDDED_AUTOMATION_JSON)
                .expect("package_automation.json parses with channel specs");
        let mut with_nightly = 0;
        for (name, automation) in &catalog {
            af_models::validate_package_channels(name, &automation.channels)
                .unwrap_or_else(|error| panic!("{error}"));
            with_nightly += usize::from(automation.channels.contains_key("nightly"));
        }
        assert!(
            with_nightly > 0,
            "at least one package declares a nightly channel"
        );
    }

    #[test]
    fn same_channel_stable_keeps_existing_rules() {
        let s = spec("semver", true);
        assert!(decide("1.0.1", "1.0.2", "stable", "stable", &s, None).update_available);
        assert_eq!(
            decide("1.0.1", "1.0.2", "stable", "stable", &s, Some("1.0.0")).floor,
            FloorChange::Clear
        );
    }

    #[test]
    fn is_newer_for_scheme_handles_all_six_schemes_and_gitea_dev_equality() {
        // pep440: .devN < aN < bN.devM < bN < rcN < final
        assert_eq!(pep440_as_semver("0.5.0.dev1"), "0.5.0-dev.1");
        assert!(is_newer_for_scheme(
            "0.5.0.dev1",
            "0.5.0a1",
            "pep440",
            "github"
        ));
        assert!(is_newer_for_scheme(
            "0.5.0b3.dev102",
            "0.5.0b3",
            "pep440",
            "github"
        ));
        assert!(!is_newer_for_scheme(
            "0.5.0b3",
            "0.5.0b3.dev102",
            "pep440",
            "github"
        ));

        // synthetic_commit: flood master + kasmvnc + vaultwarden
        assert!(is_newer_for_scheme(
            "0.0.0-master.a4c37f4",
            "0.0.0-master.b5d48e5",
            "synthetic_commit",
            "npm"
        ));
        assert!(!is_newer_for_scheme(
            "0.0.0-master.a4c37f4",
            "0.0.0-master.a4c37f4",
            "synthetic_commit",
            "npm"
        ));
        assert!(is_newer_for_scheme(
            "1.5.3-427f1df01244e072da1e606c1497a2596e9e5081",
            "1.5.4-000000001244e072da1e606c1497a2596e9e5081",
            "synthetic_commit",
            "kasmvnc_preview"
        ));
        assert!(!is_newer_for_scheme(
            "1.5.4-000000001244e072da1e606c1497a2596e9e5081",
            "1.5.3-427f1df01244e072da1e606c1497a2596e9e5081",
            "synthetic_commit",
            "kasmvnc_preview"
        ));

        // debian & date
        assert!(is_newer_for_scheme(
            "0.10.2~3770",
            "0.10.2",
            "debian",
            "apt_remote"
        ));
        assert!(!is_newer_for_scheme(
            "0.10.2",
            "0.10.2~3770",
            "debian",
            "apt_remote"
        ));
        assert!(is_newer_for_scheme(
            "2026121321+deb12",
            "2026121421+deb12",
            "date",
            "apt_remote"
        ));

        // semver with grafana source
        assert!(is_newer_for_scheme(
            "13.4.0-49939552719",
            "13.4.0",
            "semver",
            "grafana"
        ));
        assert!(!is_newer_for_scheme(
            "13.4.0",
            "13.4.0-49939552719",
            "semver",
            "grafana"
        ));

        // commit: gitea dev string == its 40-hex commit SHA
        let sha = "16dd9ee2a243503cec801788c0b041fddb0161d2";
        assert!(!is_newer_for_scheme(
            "29.0.0+dev-644-g16dd9ee2a2",
            sha,
            "commit",
            "gitea_nightly"
        ));
        assert!(is_newer_for_scheme(
            "29.0.0+dev-644-g16dd9ee2a2",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "commit",
            "gitea_nightly"
        ));
    }

    #[test]
    fn grafana_debian_scheme_orders_nightly_builds_monotonically() {
        let chain = [
            "13.4.0",
            "13.4.0-49939552719",
            "13.4.0-49950000000",
            "13.5.0-1",
        ];
        for i in 0..chain.len() {
            assert!(
                !is_newer_for_scheme(chain[i], chain[i], "debian", "grafana"),
                "same version must not be newer: {}",
                chain[i]
            );
            for j in (i + 1)..chain.len() {
                assert!(
                    is_newer_for_scheme(chain[i], chain[j], "debian", "grafana"),
                    "expected {} < {} under debian scheme",
                    chain[i],
                    chain[j]
                );
                assert!(
                    !is_newer_for_scheme(chain[j], chain[i], "debian", "grafana"),
                    "expected {} not < {} under debian scheme",
                    chain[j],
                    chain[i]
                );
            }
        }
    }

    #[test]
    fn grafana_nightly_to_stable_uses_floor_rule() {
        let grafana_nightly = PackageChannelSpec {
            label: "Nightly".to_string(),
            update_source: "grafana".to_string(),
            update_repo_url: "https://grafana.com/api/grafana/versions".to_string(),
            update_package: "grafana".to_string(),
            version_scheme: "debian".to_string(),
            comparable_with_stable: false,
            ..PackageChannelSpec::default()
        };

        // First stable check after switching nightly -> stable records the floor without downgrading.
        let first = channel_update_decision(ChannelUpdateInput {
            installed_version: "13.4.0-49939552719",
            latest_version: "13.4.0",
            update_source: "apt",
            selected_channel: "stable",
            installed_channel: "nightly",
            nightly: Some(&grafana_nightly),
            stable_floor: None,
        });
        assert!(!first.update_available);
        assert_eq!(first.floor, FloorChange::Set("13.4.0".to_string()));

        // While stable stays at the floor, still no update offered.
        let same_floor = channel_update_decision(ChannelUpdateInput {
            installed_version: "13.4.0-49939552719",
            latest_version: "13.4.0",
            update_source: "apt",
            selected_channel: "stable",
            installed_channel: "nightly",
            nightly: Some(&grafana_nightly),
            stable_floor: Some("13.4.0"),
        });
        assert!(!same_floor.update_available);
        assert_eq!(same_floor.floor, FloorChange::Keep);

        // Once stable advances past the floor, offer the stable upgrade.
        let newer_stable = channel_update_decision(ChannelUpdateInput {
            installed_version: "13.4.0-49939552719",
            latest_version: "13.5.0",
            update_source: "apt",
            selected_channel: "stable",
            installed_channel: "nightly",
            nightly: Some(&grafana_nightly),
            stable_floor: Some("13.4.0"),
        });
        assert!(newer_stable.update_available);
        assert_eq!(newer_stable.floor, FloorChange::Keep);

        // Stable -> Nightly is offered because comparable_with_stable is false.
        let to_nightly = channel_update_decision(ChannelUpdateInput {
            installed_version: "13.4.0",
            latest_version: "13.4.0-49939552719",
            update_source: "grafana",
            selected_channel: "nightly",
            installed_channel: "stable",
            nightly: Some(&grafana_nightly),
            stable_floor: None,
        });
        assert!(to_nightly.update_available);
        assert_eq!(to_nightly.floor, FloorChange::Clear);
    }
}
