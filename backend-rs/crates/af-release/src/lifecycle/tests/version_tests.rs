use super::super::*;

#[test]
fn test_source_aware_target_validation_debian_and_manifest() {
    assert!(validate_target_version("1.0~rc1-1"));
    assert!(validate_target_version("1:1.0-1"));
    assert!(validate_target_version("1.0.0+git1"));
    assert!(validate_target_version(
        "frontend=1.0,backend=2.0,proxy=3.0"
    ));
    assert!(validate_target_version(
        "frontend:1.0,backend:2.0,proxy:3.0"
    ));

    // Dangerous characters rejected
    assert!(!validate_target_version("../etc/passwd"));
    assert!(!validate_target_version("1.0.0; rm -rf /"));
    assert!(!validate_target_version("1.0.0 && whoami"));
    assert!(!validate_target_version("latest"));
    assert!(!validate_target_version("unknown"));
    assert!(!validate_target_version(""));
}

#[test]
fn test_target_validator_rejects_credential_tokens_and_preserves_debian_epoch() {
    assert!(!validate_target_version("password:secret"));
    assert!(!validate_target_version("token:abc"));
    assert!(!validate_target_version("user:pass"));
    assert!(validate_target_version("1:1.0.0~rc1-1+b1"));
    assert!(validate_target_version("0:1.0.0"));
    assert!(validate_target_version("1.0.0+build-"));
    assert!(validate_target_version("1.0.0+build--"));
}
#[test]
fn test_source_aware_prerelease_version_rules() {
    // is_valid_apt_debian_revision_suffix
    assert!(is_valid_apt_debian_revision_suffix("0.1"));
    assert!(is_valid_apt_debian_revision_suffix("1.2"));
    assert!(is_valid_apt_debian_revision_suffix("1+b1"));
    assert!(is_valid_apt_debian_revision_suffix("1deb12u1"));
    assert!(is_valid_apt_debian_revision_suffix("2ubuntu1"));
    assert!(is_valid_apt_debian_revision_suffix("1"));
    assert!(!is_valid_apt_debian_revision_suffix("rc1"));
    assert!(!is_valid_apt_debian_revision_suffix("beta.1"));
    assert!(!is_valid_apt_debian_revision_suffix("foo-1"));
    assert!(!is_valid_apt_debian_revision_suffix("0.1~rc1"));

    // APT source
    assert!(!is_prerelease_version_for_channel_with_source(
        "1.0.0-0.1",
        Some("apt")
    ));
    assert!(!is_prerelease_version_for_channel_with_source(
        "1.2.3-1.2",
        Some("apt")
    ));
    assert!(!is_prerelease_version_for_channel_with_source(
        "1:1.2.3-1+b1",
        Some("apt")
    ));
    assert!(!is_prerelease_version_for_channel_with_source(
        "1.2.3-1",
        Some("apt")
    ));
    assert!(!is_prerelease_version_for_channel_with_source(
        "2.4.5-1ubuntu1",
        Some("apt")
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1.2.3-rc1",
        Some("apt")
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1.2.3-foo-1",
        Some("apt")
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1.2.3~rc1",
        Some("apt")
    ));

    // GitLab puts the edition in the Debian revision; its release candidates stay hidden.
    assert!(validate_target_version("19.7.0-ce.0"));
    assert!(!is_prerelease_version_for_channel_with_source(
        "19.7.0-ce.0",
        Some("apt")
    ));
    for candidate in [
        "19.7.0-rc42.ce.0",
        "19.7.0-rc42-ce.0",
        "19.7.0~rc42.ce.0-0",
        "19.7.0-ce.rc1",
        "19.7.0-ce.",
    ] {
        assert!(
            is_prerelease_version_for_channel_with_source(candidate, Some("apt")),
            "{candidate}"
        );
    }

    // Git / git_tags source
    assert!(is_prerelease_version_for_channel_with_source(
        "1.2.3-1",
        Some("git_tags")
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1.0.0-0.1",
        Some("git_tags")
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1.2.3-1.2",
        Some("git_tags")
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1.2.3-foo-1",
        Some("git_tags")
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1:1.2.3-1+b1",
        Some("git_tags")
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "2.4.5-1ubuntu1",
        Some("git_tags")
    ));

    // Strict SemVer prerelease rejection for git / github sources including debug and revisions
    for src in ["github", "github_release", "git", "git_tags"] {
        assert!(is_prerelease_version_for_channel_with_source(
            "1.2.3-debug.1",
            Some(src)
        ));
        assert!(is_prerelease_version_for_channel_with_source(
            "1.2.3-1",
            Some(src)
        ));
        assert!(is_prerelease_version_for_channel_with_source(
            "1.2.3-ubuntu1",
            Some(src)
        ));
        assert!(!is_prerelease_version_for_channel_with_source(
            "1.2.3",
            Some(src)
        ));
    }

    // Default / None source
    assert!(is_prerelease_version_for_channel_with_source(
        "1.0.0-0.1",
        None
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1.2.3-1.2",
        None
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1.2.3-foo-1",
        None
    ));
    assert!(is_prerelease_version_for_channel_with_source(
        "1.2.3-debug.1",
        None
    ));
    assert!(!is_prerelease_version_for_channel_with_source(
        "1.2.3-1", None
    ));
    assert!(!is_prerelease_version_for_channel_with_source(
        "1:1.2.3-1+b1",
        None
    ));
}
#[test]
fn test_exact_apt_version_validation_and_dpkg_status_parsing() {
    for valid in [
        "1:0.14.0-1+deb12u1",
        "4.0.6+dfsg-3+deb13u1",
        "1.0.20210914-1.1+b1",
        "10.10.3+deb12",
        "0.9.21.1-1~bpo12+1",
        "2.0.3-4",
        "11.0.0",
    ] {
        assert!(
            validate_exact_apt_version(valid),
            "valid Debian version {valid:?} must be accepted"
        );
    }

    for invalid in [
        "",
        "latest",
        "v1.2.3",
        "V1.2.3",
        "1.2.*",
        "1.2.3-",
        "1.2_3",
        "deadbeef",
        "quassel-core=1:0.14.0-1",
        "1:0.14.0-1/bookworm",
        "1::0.14.0-1",
        "epoch:1.0-1",
        "1.0..2",
        "1.0 2",
    ] {
        assert!(
            !validate_exact_apt_version(invalid),
            "invalid APT target {invalid:?} must be rejected"
        );
    }

    assert_eq!(
        parse_installed_dpkg_status_version("installed 4.0.6+dfsg-3+deb13u1\n"),
        Some("4.0.6+dfsg-3+deb13u1")
    );
    assert_eq!(
        parse_installed_dpkg_status_version("installed 1:0.14.0-1+deb12u1\n"),
        Some("1:0.14.0-1+deb12u1")
    );
    for bad_dpkg in [
        "config-files 4.0.6+dfsg-3+deb13u1\n",
        "half-installed 1:0.14.0-1+deb12u1\n",
        "unpacked 1:0.14.0-1+deb12u1\n",
        "not-installed \n",
        "installed 1:0.14.0-1 extra\n",
        "installed v1.2.3\n",
        "",
    ] {
        assert_eq!(
            parse_installed_dpkg_status_version(bad_dpkg),
            None,
            "non-installed or malformed dpkg output {bad_dpkg:?} must fail closed"
        );
    }

    assert!(apt_receipt_matches_live_debian_revision(
        "apt",
        "0.14.0",
        "1:0.14.0-1+deb12u1"
    ));
    assert!(!apt_receipt_matches_live_debian_revision(
        "apt",
        "0.14.1",
        "1:0.14.0-1+deb12u1"
    ));
    assert!(!apt_receipt_matches_live_debian_revision(
        "apt",
        "0.14.0",
        "1:0.14.0~rc1-1"
    ));
}
