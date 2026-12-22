#!/usr/bin/env python3
"""Update-channel tests for installpackage-bitmagnet (Stable / Nightly beta)."""

from __future__ import annotations

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_bitmagnet_installer import BitmagnetFixture  # noqa: E402


STABLE_VER = "0.10.0"
NIGHTLY_VER = "0.10.1-beta.1"
NIGHTLY_NEWER = "0.10.1-beta.2"
PROMOTED_STABLE = "0.10.1"


def tree_snapshot(root: Path) -> set[str]:
    """Every path under the fixture root except fixture bookkeeping files."""
    skip_prefixes = ("mock-bin", "proc", "releases", "opt/AetherFlow/packages")
    out: set[str] = set()
    for p in root.rglob("*"):
        rel = p.relative_to(root).as_posix()
        if rel.startswith(skip_prefixes):
            continue
        out.add(rel)
    return out


class BitmagnetUpdateChannelTests(unittest.TestCase):
    def setUp(self) -> None:
        self.fx = BitmagnetFixture(tmp_prefix="af-bitmagnet-chan-")
        self.addCleanup(self.fx.cleanup)
        self._build_default_releases()

    def _build_default_releases(
        self,
        *,
        omit_nightly_digest: bool = False,
        omit_nightly_checksum_file: bool = False,
        corrupt_nightly_tar: bool = False,
        corrupt_nightly_checksum: bool = False,
        corrupt_nightly_digest: bool = False,
        omit_nightly_asset_for: str | None = None,
        include_promoted: bool = False,
    ) -> dict[str, str]:
        self.fx.clear_releases()
        # Old stable & prereleases (v0.10.0 has no asset digest upstream, published 2025-03-02).
        self.fx.publish_release(
            "0.10.0-beta.7",
            prerelease=True,
            published_at="2025-02-09T14:06:14Z",
            omit_release_digest=True,
        )
        self.fx.publish_release(
            STABLE_VER,
            prerelease=False,
            published_at="2025-03-02T15:13:47Z",
            omit_release_digest=True,
        )
        # Newer prereleases that must be excluded by tag_pattern or draft flag.
        self.fx.publish_release(
            "0.99.0-dev.1",
            prerelease=True,
            published_at="2026-06-02T00:00:00Z",
        )
        self.fx.publish_release(
            "0.99.0-nightly.1",
            prerelease=True,
            published_at="2026-06-03T00:00:00Z",
        )
        self.fx.publish_release(
            "0.99.0-beta.1",
            prerelease=True,
            draft=True,
            published_at="2026-06-04T00:00:00Z",
        )
        # Active nightly beta (matches upstream v0.10.1-beta.1 with both asset digest & checksums.txt).
        nightly_digests = self.fx.publish_release(
            NIGHTLY_VER,
            prerelease=True,
            published_at="2026-05-21T12:13:58Z",
            omit_release_digest=omit_nightly_digest,
            omit_checksum_file=omit_nightly_checksum_file,
            corrupt_tar_for="x86_64" if corrupt_nightly_tar else None,
            corrupt_checksum_for="x86_64" if corrupt_nightly_checksum else None,
            corrupt_release_digest_for="x86_64" if corrupt_nightly_digest else None,
            omit_release_asset_for=omit_nightly_asset_for,
        )
        if include_promoted:
            self.fx.publish_release(
                PROMOTED_STABLE,
                prerelease=False,
                published_at="2026-06-10T00:00:00Z",
            )
        return nightly_digests

    def receipt(self) -> str:
        return (self.fx.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip()

    def _assert_pre_lock_refusal(
        self,
        before_snap: set[str],
        cmds_before: int,
        *,
        fresh_host: bool = True,
    ) -> None:
        after_snap = tree_snapshot(self.fx.root)
        new_paths = sorted(
            p for p in (after_snap - before_snap) if not p.startswith("var/log/aetherflow")
        )
        self.assertEqual(new_paths, [], f"Unexpected host paths created before refusal: {new_paths}")
        self.assertEqual(self.fx.commands()[cmds_before:], [])
        if fresh_host:
            self.assertFalse((self.fx.root / "run/lock/aetherflow-bitmagnet.lock").exists())
            self.assertFalse((self.fx.root / "run/aetherflow/locks/aetherflow-bitmagnet.lock").exists())
            self.assertFalse((self.fx.root / "opt/bitmagnet").exists())
            self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())

    def _assert_no_apt_or_service_mutation(
        self,
        cmds_before: int,
        *,
        fresh_host: bool = True,
    ) -> None:
        cmds = self.fx.commands()[cmds_before:]
        self.assertFalse(
            any(c[:1] == ["apt-get"] for c in cmds),
            f"Expected no apt-get commands on early refusal, got: {cmds}",
        )
        readonly_systemctl_ops = {"show", "show-environment", "is-active", "is-enabled", "list-unit-files"}
        mutating_systemctl = [
            c for c in cmds
            if c[:1] == ["systemctl"] and (len(c) < 2 or c[1] not in readonly_systemctl_ops)
        ]
        self.assertEqual(
            mutating_systemctl,
            [],
            f"Expected no mutating systemctl commands on early refusal, got: {mutating_systemctl}",
        )
        self.assertFalse(
            any(c[:1] in (["useradd"], ["userdel"], ["ufw"], ["systemd-run"]) for c in cmds),
            f"Expected no host-mutating commands on early refusal, got: {cmds}",
        )
        self.assertFalse(
            any("/releases/download/" in " ".join(c) for c in cmds),
            f"Expected no asset downloads on early refusal, got: {cmds}",
        )
        scratch = self.fx.root / "var/tmp/aetherflow-scratch"
        self.assertEqual(list(scratch.glob("bitmagnet-tx-*")), [])
        self.assertEqual(list(scratch.glob("bitmagnet-dl-*")), [])
        if fresh_host:
            self.assertFalse((self.fx.root / "opt/bitmagnet").exists())
            self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())

    def _assert_no_install_committed(self, cmds_before: int) -> None:
        cmds = self.fx.commands()[cmds_before:]
        self.assertFalse(
            any(c[:1] == ["systemctl"] and any(a in c for a in ("start", "restart", "enable")) for c in cmds),
            f"Expected no service start on refusal, got: {cmds}",
        )
        self.assertFalse((self.fx.root / "opt/bitmagnet/.af-version").exists())
        self.assertFalse((self.fx.root / "opt/bitmagnet").exists())
        self.assertFalse((self.fx.root / "install/.bitmagnet.lock").exists())

    def test_stable_stays_stable_and_rejects_prerelease_target(self) -> None:
        # Mock publishes newer v0.10.1-beta.1 alongside v0.10.0; AF_TEST_LATEST_VERSION="auto"
        # computes /releases/latest from published releases (non-draft, non-prerelease) rather
        # than hardcoding STABLE_VER. No AF_VERSION_SCHEME is passed (matching runner Stable env).
        res = self.fx.run_install(AF_TEST_LATEST_VERSION="auto")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        curl_cmds = [" ".join(c) for c in self.fx.commands() if c[:1] == ["curl"]]
        self.assertTrue(any("/releases/latest" in c for c in curl_cmds), curl_cmds)
        self.assertFalse(any("/releases?per_page" in c for c in curl_cmds), curl_cmds)
        self.assertFalse(any("-beta" in c for c in curl_cmds), curl_cmds)

        # Stable rejects a prerelease AF_TARGET_VERSION before any host change (no AF_VERSION_SCHEME).
        before_snap = tree_snapshot(self.fx.root)
        cmds_before = len(self.fx.commands())
        res_bad = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_TARGET_VERSION=NIGHTLY_VER,
        )
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("Invalid bitmagnet stable version", res_bad.stdout + res_bad.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        self._assert_pre_lock_refusal(before_snap, cmds_before, fresh_host=False)

    def test_nightly_without_target_version_resolves_highest_matching_prerelease(self) -> None:
        res = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)
        self.assertIn(
            f"bitmagnet-{NIGHTLY_VER}-x86_64",
            (self.fx.root / "opt/bitmagnet/bitmagnet").read_text(encoding="utf-8"),
        )
        self.assertTrue((self.fx.root / "install/.bitmagnet.lock").is_file())
        scratch = self.fx.root / "var/tmp/aetherflow-scratch"
        self.assertEqual(list(scratch.glob("bitmagnet-tx-*")), [])

    def test_nightly_target_version_validation_good_and_bad(self) -> None:
        # Bad nightly target versions (syntax, unsupported prerelease label, or < MIN_BITMAGNET_VERSION)
        # must be rejected before flock or any host change.
        bad_targets = (
            "../evil",
            "latest",
            "0.10.1-beta.1;id",
            "0.10.1-dev.1",
            "0.10.1-nightly.1",
            "0.10.1-beta1",
            "0.9.5",
            "0.10.0-rc.1",
            "0.10.0-beta.7",
            "0.10.0-alpha.1",
        )
        for bad_ver in bad_targets:
            with self.subTest(bad_ver=bad_ver):
                before_snap = tree_snapshot(self.fx.root)
                cmds_before = len(self.fx.commands())
                res = self.fx.run_install(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res.returncode, 0, f"Expected refusal for {bad_ver}")
                self._assert_pre_lock_refusal(before_snap, cmds_before)

        # Valid alpha/rc/beta prerelease target (with leading v) succeeds.
        self.fx.publish_release("0.10.1-rc.1", prerelease=True, published_at="2026-05-25T00:00:00Z")
        res_ok = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="v0.10.1-rc.1",
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(self.receipt(), "0.10.1-rc.1")

    def test_nightly_allows_stable_release_without_asset_digest_when_checksums_present(self) -> None:
        # Real upstream v0.10.0 (2025-03-02) is a non-prerelease without GitHub asset.digest,
        # verified by bitmagnet_0.10.0_checksums.txt.
        res = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=STABLE_VER,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)

    def test_invalid_update_channel_refused_before_any_change(self) -> None:
        for bad_ch in ("edge", "beta", "rc", "STABLE", "nightly;id"):
            with self.subTest(bad_ch=bad_ch):
                before_snap = tree_snapshot(self.fx.root)
                cmds_before = len(self.fx.commands())
                res = self.fx.run_install(AF_UPDATE_CHANNEL=bad_ch)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("Invalid AF_UPDATE_CHANNEL", res.stdout + res.stderr)
                self._assert_pre_lock_refusal(before_snap, cmds_before)

    def test_invalid_version_scheme_refused_before_any_change(self) -> None:
        for bad_scheme in ("bogus", "debian", "date", "SEMVER"):
            for channel in ("stable", "nightly"):
                with self.subTest(bad_scheme=bad_scheme, channel=channel):
                    before_snap = tree_snapshot(self.fx.root)
                    cmds_before = len(self.fx.commands())
                    res = self.fx.run_install(
                        AF_UPDATE_CHANNEL=channel,
                        AF_VERSION_SCHEME=bad_scheme,
                    )
                    self.assertNotEqual(res.returncode, 0)
                    self.assertIn("Unsupported AF_VERSION_SCHEME", res.stdout + res.stderr)
                    self._assert_pre_lock_refusal(before_snap, cmds_before)

    def test_fresh_host_nightly_digest_refusal_runs_no_apt_get(self) -> None:
        # Finding 1: fresh host (no local PostgreSQL, no python3-yaml) pinned to a pre-release
        # without a published digest refuses BEFORE running apt-get and leaves no lock file.
        self._build_default_releases(omit_nightly_digest=True)
        cmds_before = len(self.fx.commands())
        res = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_TEST_PG_DOWN="1",
            AF_TEST_PYYAML_PREINSTALLED="0",
        )
        out = res.stdout + res.stderr
        self.assertNotEqual(res.returncode, 0, out)
        self.assertIn("missing published SHA-256 asset digest", out)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)
        self.assertFalse((self.fx.root / "pg-installed").exists())
        self.assertFalse((self.fx.root / "pyyaml-installed").exists())

    def test_missing_digest_or_checksums_on_prerelease_refused(self) -> None:
        # 1. Missing GitHub release asset digest (even if checksums.txt exists): refused before apt-get.
        self._build_default_releases(omit_nightly_digest=True)
        for env in (
            {"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"},
            {"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver", "AF_TARGET_VERSION": NIGHTLY_VER},
        ):
            with self.subTest(case="missing_digest", pinned="AF_TARGET_VERSION" in env):
                cmds_before = len(self.fx.commands())
                res = self.fx.run_install(**env)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("missing published SHA-256 asset digest", res.stdout + res.stderr)
                self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

        # 2. Missing checksums.txt manifest (even if GitHub release asset digest exists): refused.
        self._build_default_releases(omit_nightly_checksum_file=True)
        for env in (
            {"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"},
            {"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver", "AF_TARGET_VERSION": NIGHTLY_VER},
        ):
            with self.subTest(case="missing_checksums", pinned="AF_TARGET_VERSION" in env):
                cmds_before = len(self.fx.commands())
                res = self.fx.run_install(**env)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("Failed to download upstream SHA-256 checksums manifest", res.stdout + res.stderr)
                self._assert_no_install_committed(cmds_before)

        # 3. Missing both digest and checksums.txt: refused before apt-get on missing digest.
        self._build_default_releases(omit_nightly_digest=True, omit_nightly_checksum_file=True)
        cmds_before = len(self.fx.commands())
        res_both = self.fx.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(res_both.returncode, 0)
        self.assertIn("missing published SHA-256 asset digest", res_both.stdout + res_both.stderr)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

    def test_operator_pin_exception_on_prerelease_without_digest(self) -> None:
        # Finding 4(b): pre-release without a GitHub digest is refused unless operator supplies
        # an explicit hash pin (AF_BITMAGNET_SHA256); a wrong hash is refused.
        digests = self._build_default_releases(omit_nightly_digest=True)
        good_sha = digests["x86_64"]

        # 1. Wrong operator hash -> refused.
        cmds_before = len(self.fx.commands())
        res_wrong = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_BITMAGNET_SHA256="0" * 64,
        )
        self.assertNotEqual(res_wrong.returncode, 0)
        self.assertIn("SHA-256 digest mismatch", res_wrong.stdout + res_wrong.stderr + self.fx.install_log())
        self._assert_no_install_committed(cmds_before)

        # 2. Correct operator hash -> accepted even without GitHub asset digest.
        res_ok = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_BITMAGNET_SHA256=good_sha,
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        # 3. Correct operator hash + failed /releases/tags metadata fetch -> proceeds on operator pin.
        fx2 = BitmagnetFixture(tmp_prefix="af-bitmagnet-chan-pin-")
        self.addCleanup(fx2.cleanup)
        fx2.clear_releases()
        digests2 = fx2.publish_release(NIGHTLY_VER, prerelease=True, omit_release_digest=True)
        res_pin_no_meta = fx2.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_TEST_FAILURE="github-tag",
            AF_BITMAGNET_SHA256=digests2["x86_64"],
        )
        self.assertEqual(res_pin_no_meta.returncode, 0, res_pin_no_meta.stdout + res_pin_no_meta.stderr)
        self.assertEqual(
            (fx2.root / "opt/bitmagnet/.af-version").read_text(encoding="utf-8").strip(),
            NIGHTLY_VER,
        )

    def test_fail_closed_nightly_metadata_branches(self) -> None:
        # 1. Pinned /releases/tags fetch failure without operator pin -> refused before apt-get.
        cmds_before = len(self.fx.commands())
        res_tag_fail = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_TEST_FAILURE="github-tag",
        )
        self.assertNotEqual(res_tag_fail.returncode, 0)
        self.assertIn("Failed to fetch GitHub release metadata", res_tag_fail.stdout + res_tag_fail.stderr)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

        # 2. Unpinned GitHub discovery failure -> refused cleanly before apt-get (Finding 8 plain call).
        cmds_before = len(self.fx.commands())
        res_gh_fail = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TEST_FAILURE="github",
        )
        self.assertNotEqual(res_gh_fail.returncode, 0)
        self.assertIn("Failed to query GitHub releases", res_gh_fail.stdout + res_gh_fail.stderr)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

        # 3. Release JSON missing the arch asset (omit_release_asset_for) -> refused unpinned & pinned.
        self._build_default_releases(omit_nightly_asset_for="x86_64")
        for env in (
            {"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"},
            {"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver", "AF_TARGET_VERSION": NIGHTLY_VER},
        ):
            with self.subTest(case="missing_arch_asset", pinned="AF_TARGET_VERSION" in env):
                cmds_before = len(self.fx.commands())
                res_asset = self.fx.run_install(**env)
                self.assertNotEqual(res_asset.returncode, 0)
                self.assertIn(
                    f"is missing asset bitmagnet_{NIGHTLY_VER}_linux_x86_64.tar.gz",
                    res_asset.stdout + res_asset.stderr,
                )
                self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

        # 4. Pinned fetch returning a different tag_name -> refused before apt-get.
        self._build_default_releases()
        cmds_before = len(self.fx.commands())
        res_mismatch = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_TEST_OVERRIDE_RELEASE_TAG="v0.10.2-beta.1",
        )
        out_mismatch = res_mismatch.stdout + res_mismatch.stderr
        self.assertNotEqual(res_mismatch.returncode, 0)
        self.assertIn("GitHub release tag mismatch", out_mismatch)
        self.assertIn("'v0.10.1-beta.1'", out_mismatch)
        self.assertIn("'v0.10.2-beta.1'", out_mismatch)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

        # 5. Finding 7: untrusted tag / URL with ANSI control chars is escaped via !r in errors.
        cmds_before = len(self.fx.commands())
        res_ansi_tag = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_TEST_OVERRIDE_RELEASE_TAG="v0.10.1\x1b[31m-evil",
        )
        out_ansi_tag = res_ansi_tag.stdout + res_ansi_tag.stderr + self.fx.install_log()
        self.assertNotEqual(res_ansi_tag.returncode, 0)
        self.assertIn("Invalid bitmagnet release tag", out_ansi_tag)
        self.assertIn("\\x1b[31m", out_ansi_tag)
        self.assertNotIn("\x1b[31m-evil", out_ansi_tag)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

        self.fx.publish_release(
            "0.10.2-beta.2",
            prerelease=True,
            published_at="2026-06-16T00:00:00Z",
            override_download_url_for={"x86_64": "https://evil.example/\x1b[31mbitmagnet.tar.gz"},
        )
        cmds_before = len(self.fx.commands())
        res_ansi_url = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="0.10.2-beta.2",
        )
        out_ansi_url = res_ansi_url.stdout + res_ansi_url.stderr + self.fx.install_log()
        self.assertNotEqual(res_ansi_url.returncode, 0)
        self.assertIn("Unexpected download URL", out_ansi_url)
        self.assertIn("\\x1b[31m", out_ansi_url)
        self.assertNotIn("\x1b[31mbitmagnet", out_ansi_url)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

        # 6. Finding 6: Python stderr noise during release inspection must NOT shift fields
        # or bypass the missing-digest refusal; unexpected stdout field count must refuse.
        self._build_default_releases(omit_nightly_digest=True)
        cmds_before = len(self.fx.commands())
        res_stderr = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_TEST_PYTHON_STDERR_WARNING="1",
        )
        self.assertNotEqual(res_stderr.returncode, 0)
        self.assertIn("missing published SHA-256 asset digest", res_stderr.stdout + res_stderr.stderr)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

        self._build_default_releases()
        cmds_before = len(self.fx.commands())
        res_bad_meta = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_TEST_PYTHON_BAD_META_STDOUT="1",
        )
        self.assertNotEqual(res_bad_meta.returncode, 0)
        self.assertIn("Unexpected metadata output", res_bad_meta.stdout + res_bad_meta.stderr)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

    def test_corrupt_asset_or_digest_mismatch_and_bad_release_metadata_refused(self) -> None:
        # 1. Corrupt tarball bytes -> refused.
        self._build_default_releases(corrupt_nightly_tar=True)
        cmds_before = len(self.fx.commands())
        res_tar = self.fx.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(res_tar.returncode, 0)
        self.assertIn("SHA-256 digest mismatch", res_tar.stdout + res_tar.stderr + self.fx.install_log())
        self._assert_no_install_committed(cmds_before)

        # 2. Corrupt checksums.txt while GitHub asset digest matches -> refused.
        self._build_default_releases(corrupt_nightly_checksum=True)
        cmds_before = len(self.fx.commands())
        res_chk = self.fx.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(res_chk.returncode, 0)
        self.assertIn("SHA-256 digest mismatch", res_chk.stdout + res_chk.stderr + self.fx.install_log())
        self._assert_no_install_committed(cmds_before)

        # 3. Corrupt GitHub asset digest while checksums.txt matches -> refused.
        self._build_default_releases(corrupt_nightly_digest=True)
        cmds_before = len(self.fx.commands())
        res_dig = self.fx.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(res_dig.returncode, 0)
        self.assertIn("SHA-256 digest mismatch", res_dig.stdout + res_dig.stderr + self.fx.install_log())
        self._assert_no_install_committed(cmds_before)

        # 4. Pinned draft release -> refused before apt-get.
        self._build_default_releases()
        cmds_before = len(self.fx.commands())
        res_draft = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="0.99.0-beta.1",
        )
        self.assertNotEqual(res_draft.returncode, 0)
        self.assertIn("Refusing draft GitHub release", res_draft.stdout + res_draft.stderr)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

        # 5. Unexpected browser_download_url host -> refused before apt-get.
        self.fx.publish_release(
            "0.10.2-beta.1",
            prerelease=True,
            published_at="2026-06-15T00:00:00Z",
            override_download_url_for={"x86_64": "https://evil.example/bitmagnet.tar.gz"},
        )
        cmds_before = len(self.fx.commands())
        res_host = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="0.10.2-beta.1",
        )
        self.assertNotEqual(res_host.returncode, 0)
        self.assertIn("Unexpected download URL", res_host.stdout + res_host.stderr)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=True)

    def test_stable_reinstall_over_empty_or_garbled_receipt_refused(self) -> None:
        # Finding 5: intentional Stable fail-closed delta under default semver scheme.
        res1 = self.fx.run_install(AF_TEST_LATEST_VERSION="auto")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        receipt_path = self.fx.root / "opt/bitmagnet/.af-version"
        for bad_content in ("\n", "not-a-semver\n"):
            with self.subTest(bad_content=bad_content):
                receipt_path.write_text(bad_content, encoding="utf-8")
                cmds_before = len(self.fx.commands())
                # Runner omits AF_VERSION_SCHEME on Stable; installer defaults to semver.
                res2 = self.fx.run_install(
                    AF_PACKAGE_ACTION="reinstall",
                    AF_UPDATE_CHANNEL="stable",
                    AF_TEST_LATEST_VERSION="auto",
                )
                self.assertNotEqual(res2.returncode, 0)
                self.assertIn("Refusing to downgrade", res2.stdout + res2.stderr)
                self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=False)

    def test_receipt_semver_ordering_channel_transitions_and_no_silent_downgrade(self) -> None:
        # 1. Start on Stable 0.10.0 (no AF_VERSION_SCHEME, matching runner Stable env).
        res1 = self.fx.run_install(AF_TEST_LATEST_VERSION="auto")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)

        # 2. Upgrade Stable 0.10.0 -> Nightly 0.10.1-beta.1.
        res2 = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        # 3. Upgrade Nightly 0.10.1-beta.1 -> Nightly 0.10.1-beta.2.
        self.fx.publish_release(NIGHTLY_NEWER, prerelease=True, published_at="2026-06-01T00:00:00Z")
        res3 = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_NEWER)

        # 4. Downgrade Nightly 0.10.1-beta.2 -> Nightly 0.10.1-beta.1 is refused before apt-get/download.
        cmds_before = len(self.fx.commands())
        res_down_pre = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
        )
        self.assertNotEqual(res_down_pre.returncode, 0)
        self.assertIn("Refusing to downgrade", res_down_pre.stdout + res_down_pre.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_NEWER)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=False)

        # 5. Moving Nightly 0.10.1-beta.2 -> older Stable 0.10.0 without AF_CHANNEL_SWITCH is refused.
        #    Runner omits AF_VERSION_SCHEME on Stable without switch; installer default semver applies.
        cmds_before = len(self.fx.commands())
        res_old_stable = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_TEST_LATEST_VERSION="auto",
        )
        self.assertNotEqual(res_old_stable.returncode, 0)
        self.assertIn("Refusing to downgrade", res_old_stable.stdout + res_old_stable.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_NEWER)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=False)

        # 6a. Channel-switch update with AF_CHANNEL_SWITCH=1 MUST still refuse a SemVer downgrade
        #     (0.10.1-beta.2 -> older Stable 0.10.0) before apt-get or service mutation.
        cmds_before = len(self.fx.commands())
        res_switch_down = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
            AF_TEST_LATEST_VERSION="auto",
        )
        out_switch_down = res_switch_down.stdout + res_switch_down.stderr
        self.assertNotEqual(res_switch_down.returncode, 0)
        self.assertIn("Refusing to downgrade", out_switch_down)
        self.assertIn(
            f"Refusing channel-switch downgrade to {STABLE_VER}: bitmagnet PostgreSQL migrations are forward-only.",
            out_switch_down,
        )
        self.assertEqual(self.receipt(), NIGHTLY_NEWER)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=False)

        # 6b. Catalog-withdrawal Reinstall (action=reinstall, stable, AF_CHANNEL_SWITCH=1, no target,
        #     AF_VERSION_SCHEME unset) is the sole exception allowing Nightly -> older Stable.
        res_switch = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_TEST_LATEST_VERSION="auto",
        )
        self.assertEqual(res_switch.returncode, 0, res_switch.stdout + res_switch.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)

        # 7. Upgrade back Stable 0.10.0 -> Nightly 0.10.1-beta.2.
        res_back_nightly = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_back_nightly.returncode, 0, res_back_nightly.stdout + res_back_nightly.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_NEWER)

        # 8. Moving Nightly 0.10.1-beta.2 -> newer Stable 0.10.1 succeeds without AF_CHANNEL_SWITCH
        #    and without AF_VERSION_SCHEME (installer default semver orders 0.10.1 > 0.10.1-beta.2).
        self._build_default_releases(include_promoted=True)
        res_promote = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_TEST_LATEST_VERSION="auto",
        )
        self.assertEqual(res_promote.returncode, 0, res_promote.stdout + res_promote.stderr)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)

        # 9. Moving Stable 0.10.1 -> Nightly 0.10.1-beta.1 is refused as a SemVer downgrade.
        cmds_before = len(self.fx.commands())
        res_back_beta = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
        )
        self.assertNotEqual(res_back_beta.returncode, 0)
        self.assertIn("Refusing to downgrade", res_back_beta.stdout + res_back_beta.stderr)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=False)

    def test_channel_switch_update_nightly_to_newer_stable_allowed(self) -> None:
        """Case 1a: update-check-gated Nightly -> strictly newer Stable with AF_CHANNEL_SWITCH=1 succeeds."""
        res_n = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_n.returncode, 0, res_n.stdout + res_n.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        self._build_default_releases(include_promoted=True)
        res_promote = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=PROMOTED_STABLE,
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_promote.returncode, 0, res_promote.stdout + res_promote.stderr)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)

    def test_channel_switch_update_stable_to_newer_nightly_allowed(self) -> None:
        """Stable -> strictly newer Nightly update with AF_CHANNEL_SWITCH=1 succeeds."""
        res_s = self.fx.run_install(AF_TEST_LATEST_VERSION="auto")
        self.assertEqual(res_s.returncode, 0, res_s.stdout + res_s.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)

        res_n = self.fx.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=NIGHTLY_VER,
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_n.returncode, 0, res_n.stdout + res_n.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

    def test_catalog_withdrawal_reinstall_moves_nightly_to_older_stable(self) -> None:
        """Case 1b: catalog-withdrawal Reinstall (action=reinstall, stable, AF_CHANNEL_SWITCH=1,
        no target, AF_VERSION_SCHEME unset) moves Nightly back to Stable even when Stable is older."""
        res_n = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_n.returncode, 0, res_n.stdout + res_n.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        res_reinstall = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_TEST_LATEST_VERSION="auto",
        )
        out = res_reinstall.stdout + res_reinstall.stderr
        self.assertEqual(res_reinstall.returncode, 0, out)
        self.assertIn("Channel switch: accepting version transition", out)
        self.assertEqual(self.receipt(), STABLE_VER)

    def test_channel_switch_install_without_target_refuses_downgrades_before_apt(self) -> None:
        """Case 2: API install-on-installed with AF_CHANNEL_SWITCH=1 and no target must refuse
        downgrades before any host change, while still allowing same-or-newer installs."""
        # 2a) Nightly 0.10.1-beta.1 -> older Stable 0.10.0 refused before apt-get/systemctl/download.
        res_n = self.fx.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_n.returncode, 0, res_n.stdout + res_n.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)
        binary_before = (self.fx.root / "opt/bitmagnet/bitmagnet").read_text(encoding="utf-8")
        lock_mtime_before = (self.fx.root / "install/.bitmagnet.lock").stat().st_mtime_ns

        cmds_before = len(self.fx.commands())
        res_n2s = self.fx.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
            AF_TEST_LATEST_VERSION="auto",
        )
        out_n2s = res_n2s.stdout + res_n2s.stderr
        self.assertNotEqual(res_n2s.returncode, 0, "silent downgrade accepted:\n" + out_n2s[-2000:])
        self.assertIn("Refusing to downgrade", out_n2s)
        self.assertIn(
            f"Refusing channel-switch downgrade to {STABLE_VER}: bitmagnet PostgreSQL migrations are forward-only. "
            "Wait for a strictly newer Stable release, or uninstall and install on Stable "
            "(see docs/marketplace.md 'Returning to Stable immediately').",
            out_n2s,
        )
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=False)
        self.assertEqual(self.receipt(), NIGHTLY_VER)
        self.assertEqual((self.fx.root / "opt/bitmagnet/bitmagnet").read_text(encoding="utf-8"), binary_before)
        self.assertEqual((self.fx.root / "install/.bitmagnet.lock").stat().st_mtime_ns, lock_mtime_before)

        # 2b) Same-or-newer install with AF_CHANNEL_SWITCH=1 and no target still works.
        self._build_default_releases(include_promoted=True)
        res_same_or_newer = self.fx.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
            AF_TEST_LATEST_VERSION="auto",
        )
        self.assertEqual(res_same_or_newer.returncode, 0, res_same_or_newer.stdout + res_same_or_newer.stderr)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)

        # 2c) Release-day overlap: Stable 0.10.1 -> Nightly 0.10.1-beta.1 refused on install+switch.
        self._build_default_releases(include_promoted=False)
        cmds_before = len(self.fx.commands())
        res_s2n = self.fx.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
        )
        out_s2n = res_s2n.stdout + res_s2n.stderr
        self.assertNotEqual(res_s2n.returncode, 0, "silent release-day downgrade accepted:\n" + out_s2n[-2000:])
        self.assertIn("Refusing to downgrade", out_s2n)
        self.assertIn(
            f"Refusing channel-switch downgrade to {NIGHTLY_VER}: bitmagnet PostgreSQL migrations are forward-only. "
            "Wait for a strictly newer Stable release, or uninstall and install on Stable "
            "(see docs/marketplace.md 'Returning to Stable immediately').",
            out_s2n,
        )
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=False)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)

        # 2d) Reinstall + nightly + AF_CHANNEL_SWITCH=1 is NOT a catalog-withdrawal exception -> refused.
        cmds_before = len(self.fx.commands())
        res_reinst_n = self.fx.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
        )
        out_reinst_n = res_reinst_n.stdout + res_reinst_n.stderr
        self.assertNotEqual(res_reinst_n.returncode, 0)
        self.assertIn("Refusing to downgrade", out_reinst_n)
        self.assertIn(
            f"Refusing channel-switch downgrade to {NIGHTLY_VER}: bitmagnet PostgreSQL migrations are forward-only.",
            out_reinst_n,
        )
        self._assert_no_apt_or_service_mutation(cmds_before, fresh_host=False)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)


if __name__ == "__main__":
    unittest.main()
