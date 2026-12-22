"""Unit tests for shared Marketplace update-channel Bash helpers."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, read_common_sh_source, stage_common_sh_into
from test_apt_exact_versions import SyntheticAptEnvironment


SHA_A = "427f1df01244e072da1e606c1497a2596e9e5081"
SHA_B = "87a127408e894222e79c305252759f573a4278c7"
SHA_DIGITS = "1234567890123456789012345678901234567890"


class _ChannelLibTestCase(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-channel-helpers-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        self.common_sh = stage_common_sh_into(self.root / "packages")

    def clean_env(self, **overrides):
        env = {
            key: value
            for key, value in os.environ.items()
            if key
            not in (
                "AF_UPDATE_CHANNEL",
                "AF_CHANNEL_SWITCH",
                "AF_VERSION_SCHEME",
                "AF_TARGET_VERSION",
                "AF_ALLOW_DOWNGRADE",
                "AF_ALLOW_RELEASE_FALLBACK",
                "AF_TX_DIR",
                "AF_GITHUB_TOKEN",
                "GITHUB_TOKEN",
            )
        }
        env.update(
            {
                "LOCK_DIR": str(self.root / "install"),
                "LOGFILE": str(self.root / "test.log"),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
            }
        )
        for key, value in overrides.items():
            if value is None:
                env.pop(key, None)
            else:
                env[key] = value
        return env

    def run_with_common(self, body, args=(), **env_overrides):
        script = f'set -euo pipefail\nsource "{self.common_sh}"\n{body}\n'
        return subprocess.run(
            ["bash", "-c", script, "--", *args],
            env=self.clean_env(**env_overrides),
            text=True,
            capture_output=True,
            timeout=15,
        )


class UpdateChannelSelectionTests(_ChannelLibTestCase):
    def test_af_update_channel_defaults_to_stable_and_accepts_valid_values(self):
        for raw, expected in ((None, "stable"), ("", "stable"), ("stable", "stable"), ("nightly", "nightly")):
            with self.subTest(AF_UPDATE_CHANNEL=raw):
                res = self.run_with_common("af_update_channel", AF_UPDATE_CHANNEL=raw)
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(res.stdout, f"{expected}\n")
                self.assertEqual(res.stderr, "")

    def test_af_update_channel_fails_closed_on_invalid_values(self):
        for invalid in ("beta", "canary", "STABLE", "NIGHTLY", " nightly", "nightly ", " ", "nightly;id"):
            with self.subTest(AF_UPDATE_CHANNEL=invalid):
                res = self.run_with_common("af_update_channel", AF_UPDATE_CHANNEL=invalid)
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(res.stdout, "")
                self.assertIn("Invalid AF_UPDATE_CHANNEL", res.stderr)

    def test_af_is_nightly_reflects_channel_and_fails_closed(self):
        res_nightly = self.run_with_common("af_is_nightly", AF_UPDATE_CHANNEL="nightly")
        self.assertEqual(res_nightly.returncode, 0, res_nightly.stderr)
        self.assertEqual(res_nightly.stderr, "")

        for stable_val in (None, "", "stable"):
            with self.subTest(AF_UPDATE_CHANNEL=stable_val):
                res = self.run_with_common("af_is_nightly", AF_UPDATE_CHANNEL=stable_val)
                self.assertNotEqual(res.returncode, 0)
                self.assertEqual(res.stderr, "")

        res_bad = self.run_with_common("af_is_nightly", AF_UPDATE_CHANNEL="beta")
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", res_bad.stderr)


class GitBranchHeadCommitTests(_ChannelLibTestCase):
    def _make_local_repo(self):
        work = self.root / "work-repo"
        bare = self.root / "remote.git"
        work.mkdir()
        git_env = {
            **os.environ,
            "GIT_AUTHOR_NAME": "Test",
            "GIT_AUTHOR_EMAIL": "test@example.com",
            "GIT_COMMITTER_NAME": "Test",
            "GIT_COMMITTER_EMAIL": "test@example.com",
        }
        subprocess.run(["git", "init", "-b", "main", str(work)], check=True, env=git_env, capture_output=True)
        (work / "README.md").write_text("main\n")
        subprocess.run(["git", "-C", str(work), "add", "."], check=True, env=git_env, capture_output=True)
        subprocess.run(["git", "-C", str(work), "commit", "-m", "init"], check=True, env=git_env, capture_output=True)
        main_sha = subprocess.run(
            ["git", "-C", str(work), "rev-parse", "HEAD"], check=True, text=True, capture_output=True
        ).stdout.strip()

        subprocess.run(["git", "-C", str(work), "checkout", "-b", "develop"], check=True, env=git_env, capture_output=True)
        (work / "README.md").write_text("develop\n")
        subprocess.run(["git", "-C", str(work), "commit", "-am", "dev"], check=True, env=git_env, capture_output=True)
        dev_sha = subprocess.run(
            ["git", "-C", str(work), "rev-parse", "HEAD"], check=True, text=True, capture_output=True
        ).stdout.strip()

        subprocess.run(["git", "-C", str(work), "checkout", "-b", "release/2.0"], check=True, env=git_env, capture_output=True)
        (work / "README.md").write_text("rel\n")
        subprocess.run(["git", "-C", str(work), "commit", "-am", "rel"], check=True, env=git_env, capture_output=True)
        rel_sha = subprocess.run(
            ["git", "-C", str(work), "rev-parse", "HEAD"], check=True, text=True, capture_output=True
        ).stdout.strip()

        subprocess.run(["git", "clone", "--bare", str(work), str(bare)], check=True, env=git_env, capture_output=True)
        return f"file://{bare}", {"main": main_sha, "develop": dev_sha, "release/2.0": rel_sha}

    def test_resolves_real_branches_and_fails_on_missing_branch(self):
        url, shas = self._make_local_repo()
        for branch, expected in shas.items():
            with self.subTest(branch=branch):
                res = self.run_with_common('git_branch_head_commit "$1" "$2"', args=(url, branch))
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(res.stdout, f"{expected}\n")

        missing = self.run_with_common('git_branch_head_commit "$1" "$2"', args=(url, "does-not-exist"))
        self.assertNotEqual(missing.returncode, 0)
        self.assertEqual(missing.stdout, "")

    def test_normalizes_uppercase_sha_and_rejects_malformed_ls_remote_output(self):
        fake_bin = self.root / "fake-git-bin"
        fake_bin.mkdir()
        fake_git = fake_bin / "git"
        fake_git.write_text(
            "#!/bin/bash\n"
            'printf "%s\\n" "$*" >> "$FAKE_GIT_LOG"\n'
            'printf "%b" "$FAKE_GIT_OUTPUT"\n'
            'exit "${FAKE_GIT_EXIT:-0}"\n'
        )
        fake_git.chmod(0o755)
        log_file = self.root / "git.log"
        path_env = f"{fake_bin}:{os.environ.get('PATH', '/usr/bin:/bin')}"

        # Uppercase 40-hex normalized to lowercase
        res_upper = self.run_with_common(
            f'export PATH="{fake_bin}:$PATH"\n'
            'git_branch_head_commit "https://github.com/example/app.git" "develop"',
            FAKE_GIT_LOG=str(log_file),
            FAKE_GIT_OUTPUT=f"{SHA_A.upper()}\\trefs/heads/develop\\n",
        )
        self.assertEqual(res_upper.returncode, 0, res_upper.stderr)
        self.assertEqual(res_upper.stdout, f"{SHA_A}\n")
        self.assertIn("ls-remote --exit-code -- https://github.com/example/app.git refs/heads/develop", log_file.read_text())

        # Malformed outputs fail closed
        for label, bad_out in (
            ("short_sha", "deadbeef\\trefs/heads/develop\\n"),
            ("wrong_ref", f"{SHA_A}\\trefs/heads/main\\n"),
            ("non_hex", f"{'z' * 40}\\trefs/heads/develop\\n"),
            ("multi_line", f"{SHA_A}\\trefs/heads/develop\\n{SHA_B}\\trefs/heads/develop\\n"),
            ("empty", ""),
        ):
            with self.subTest(bad_output=label):
                res = self.run_with_common(
                    f'export PATH="{fake_bin}:$PATH"\n'
                    'git_branch_head_commit "https://github.com/example/app.git" "develop"',
                    FAKE_GIT_LOG=str(log_file),
                    FAKE_GIT_OUTPUT=bad_out,
                )
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(res.stdout, "")

    def test_rejects_unsafe_url_or_branch_before_invoking_git(self):
        fake_bin = self.root / "no-git-bin"
        fake_bin.mkdir()
        log_file = self.root / "should-not-run.log"
        fake_git = fake_bin / "git"
        fake_git.write_text(f'#!/bin/bash\necho invoked >> "{log_file}"\nexit 0\n')
        fake_git.chmod(0o755)

        bad_pairs = (
            ("--upload-pack=evil", "develop"),
            ("http://github.com/example/app.git", "develop"),
            ("git://github.com/example/app.git", "develop"),
            ("https://github.com/example/app.git", "--all"),
            ("https://github.com/example/app.git", "../tags/v1"),
            ("https://github.com/example/app.git", "dev@{0}"),
            ("https://github.com/example/app.git", "dev branch"),
            ("https://github.com/example/app.git", "/leading"),
            ("https://github.com/example/app.git", "trailing/"),
            ("https://github.com/example/app.git", ""),
            ("", "develop"),
        )
        for url, branch in bad_pairs:
            with self.subTest(url=url, branch=branch):
                res = self.run_with_common(
                    f'export PATH="{fake_bin}:$PATH"\n'
                    'git_branch_head_commit "$1" "$2"',
                    args=(url, branch),
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertEqual(res.stdout, "")
        self.assertFalse(log_file.exists(), "git should never be called on invalid inputs")


class GitHubReleasePickerTests(_ChannelLibTestCase):
    def _write_fake_curl_script(self, responses):
        """Create a fake curl binary that logs calls and serves URL-keyed responses."""
        fake_bin = self.root / "fake-curl-bin"
        fake_bin.mkdir(exist_ok=True)
        resp_path = self.root / "curl-responses.json"
        log_path = self.root / "curl-calls.jsonl"
        resp_path.write_text(json.dumps(responses))
        curl_bin = fake_bin / "curl"
        curl_bin.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "from pathlib import Path\n"
            "args = sys.argv[1:]\n"
            "with Path(os.environ['AF_FAKE_CURL_LOG']).open('a') as fh:\n"
            "    fh.write(json.dumps(args) + '\\n')\n"
            "url = next((a for a in reversed(args) if a.startswith('https://') or a.startswith('http://')), '')\n"
            "table = json.loads(Path(os.environ['AF_FAKE_CURL_RESP']).read_text())\n"
            "if url not in table:\n"
            "    sys.stderr.write(f'unexpected url: {url}\\n')\n"
            "    sys.exit(22)\n"
            "entry = table[url]\n"
            "if isinstance(entry, dict) and 'exit' in entry:\n"
            "    sys.exit(int(entry['exit']))\n"
            "if isinstance(entry, str):\n"
            "    sys.stdout.write(entry)\n"
            "else:\n"
            "    sys.stdout.write(json.dumps(entry))\n"
        )
        curl_bin.chmod(0o755)
        return fake_bin, resp_path, log_path

    def _run_picker(self, cmd, responses, args=(), **env_overrides):
        fake_bin, resp_path, log_path = self._write_fake_curl_script(responses)
        if log_path.exists():
            log_path.unlink()
        # Keep fake_bin ahead of PATH even after common.sh prepends system dirs
        prelude = f'export PATH="{fake_bin}:$PATH"\n'
        res = self.run_with_common(
            prelude + cmd,
            args=args,
            AF_FAKE_CURL_RESP=str(resp_path),
            AF_FAKE_CURL_LOG=str(log_path),
            **env_overrides,
        )
        calls = (
            [json.loads(line) for line in log_path.read_text().splitlines() if line.strip()]
            if log_path.exists()
            else []
        )
        return res, calls

    def test_nightly_picker_selects_highest_version_skips_drafts_and_honours_regex(self):
        releases = [
            {"tag_name": "v9.9.9", "draft": True, "prerelease": False},
            {"tag_name": "v1.1.0-b.2", "draft": False, "prerelease": True},
            {"tag_name": "v1.1.0-b.10", "draft": False, "prerelease": True},
            {"tag_name": "v1.0.2", "draft": False, "prerelease": False},
            {"tag_name": "v2.0.0-alpha.1", "draft": False, "prerelease": True},
        ]
        url = "https://api.github.com/repos/AdguardTeam/AdGuardHome/releases?per_page=100&page=1"
        res, calls = self._run_picker(
            'af_github_latest_release_json "AdguardTeam/AdGuardHome" "^v[0-9]+\\.[0-9]+\\.[0-9]+(-b\\.[0-9]+)?$"',
            {url: releases},
            AF_UPDATE_CHANNEL="nightly",
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        picked = json.loads(res.stdout)
        self.assertEqual(picked["tag_name"], "v1.1.0-b.10")
        self.assertEqual(len(calls), 1, "should stop paging when page has < 100 items")

    def test_nightly_picker_chooses_newer_stable_over_older_prerelease(self):
        cases = (
            (
                "higher_minor_stable",
                [
                    {"tag_name": "v1.9.0-beta.5", "draft": False, "prerelease": True},
                    {"tag_name": "v2.0.0", "draft": False, "prerelease": False},
                ],
                "v2.0.0",
            ),
            (
                "same_base_final_over_prerelease",
                [
                    {"tag_name": "v1.39.0-nightly.20261201", "draft": False, "prerelease": True},
                    {"tag_name": "v1.39.0", "draft": False, "prerelease": False},
                ],
                "v1.39.0",
            ),
            (
                "pep440_final_over_rc_and_beta",
                [
                    {"tag_name": "5.2.0Beta2", "draft": False, "prerelease": True},
                    {"tag_name": "5.2.0RC4", "draft": False, "prerelease": True},
                    {"tag_name": "5.2.0", "draft": False, "prerelease": False},
                ],
                "5.2.0",
            ),
            (
                "pep440_numeric_beta_ordering",
                [
                    {"tag_name": "2026.12.0b7", "draft": False, "prerelease": True},
                    {"tag_name": "2026.12.0b10", "draft": False, "prerelease": True},
                    {"tag_name": "2026.12.0b2", "draft": False, "prerelease": True},
                ],
                "2026.12.0b10",
            ),
            (
                "four_part_numeric_ordering",
                [
                    {"tag_name": "4.0.12.999", "draft": False, "prerelease": True},
                    {"tag_name": "4.0.12.1000", "draft": False, "prerelease": True},
                    {"tag_name": "4.0.14.2938", "draft": False, "prerelease": True},
                ],
                "4.0.14.2938",
            ),
            (
                "duplicati_canary_four_part",
                [
                    {"tag_name": "v2.4.1.104_canary_2026-12-05", "draft": False, "prerelease": True},
                    {"tag_name": "v2.4.2.100_canary_2026-12-12", "draft": False, "prerelease": True},
                ],
                "v2.4.2.100_canary_2026-12-12",
            ),
            (
                "paperless_beta_rc_ordering",
                [
                    {"tag_name": "v3.0.0-beta.rc2", "draft": False, "prerelease": True},
                    {"tag_name": "v3.0.0-beta.rc10", "draft": False, "prerelease": True},
                    {"tag_name": "v3.0.0-beta.rc1", "draft": False, "prerelease": True},
                ],
                "v3.0.0-beta.rc10",
            ),
        )
        for label, releases, expected_tag in cases:
            with self.subTest(case=label):
                url = "https://api.github.com/repos/example/app/releases?per_page=100&page=1"
                res, _ = self._run_picker(
                    'af_github_latest_release_json "example/app"',
                    {url: releases},
                    AF_UPDATE_CHANNEL="nightly",
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(json.loads(res.stdout)["tag_name"], expected_tag)

    def test_nightly_picker_pages_up_to_three_pages_and_stops(self):
        base = "https://api.github.com/repos/example/paged/releases?per_page=100&page="
        page1 = [{"tag_name": f"v1.0.{i}", "draft": False, "prerelease": False} for i in range(100)]
        page2 = [{"tag_name": f"v1.1.{i}", "draft": False, "prerelease": True} for i in range(100)]
        page3 = [{"tag_name": f"v1.2.{i}", "draft": False, "prerelease": True} for i in range(99)] + [
            {"tag_name": "v2.0.0-rc.1", "draft": False, "prerelease": True}
        ]
        # Page 4 intentionally omitted from responses: fetching page 4 would fail curl!
        res, calls = self._run_picker(
            'af_github_latest_release_json "example/paged"',
            {f"{base}1": page1, f"{base}2": page2, f"{base}3": page3},
            AF_UPDATE_CHANNEL="nightly",
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(json.loads(res.stdout)["tag_name"], "v2.0.0-rc.1")
        self.assertEqual(len(calls), 3)

    def test_nightly_picker_fails_closed_when_all_drafts_or_no_regex_match_or_bad_regex(self):
        url = "https://api.github.com/repos/example/app/releases?per_page=100&page=1"
        res_drafts, _ = self._run_picker(
            'af_github_latest_release_json "example/app"',
            {url: [{"tag_name": "v1.0.0", "draft": True}]},
            AF_UPDATE_CHANNEL="nightly",
        )
        self.assertNotEqual(res_drafts.returncode, 0)
        self.assertEqual(res_drafts.stdout, "")

        res_nomatch, _ = self._run_picker(
            'af_github_latest_release_json "example/app" "^v9\\."',
            {url: [{"tag_name": "v1.0.0", "draft": False}]},
            AF_UPDATE_CHANNEL="nightly",
        )
        self.assertNotEqual(res_nomatch.returncode, 0)
        self.assertEqual(res_nomatch.stdout, "")

        res_bad_re, _ = self._run_picker(
            'af_github_latest_release_json "example/app" "[unclosed"',
            {url: [{"tag_name": "v1.0.0", "draft": False}]},
            AF_UPDATE_CHANNEL="nightly",
        )
        self.assertNotEqual(res_bad_re.returncode, 0)
        self.assertIn("Invalid TAG_REGEX", res_bad_re.stderr)

    def test_nightly_picker_stops_when_temp_dir_cannot_be_created_in_a_conditional(self):
        # `if ! af_github_latest_release_json ...` disables errexit inside the helper. A failed
        # mktemp must still stop it before any page file is written (as root, an empty temp dir
        # would put them at /page-N.json).
        url = "https://api.github.com/repos/example/app/releases?per_page=100&page=1"
        res, calls = self._run_picker(
            'if ! af_github_latest_release_json "example/app"; then echo REFUSED; fi',
            {url: [{"tag_name": "v1.0.0", "draft": False}]},
            AF_UPDATE_CHANNEL="nightly",
            TMPDIR=str(self.root / "missing-tmpdir"),
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(res.stdout.strip(), "REFUSED")
        self.assertEqual(calls, [])
        self.assertIn("Failed to create a temporary directory for GitHub releases of example/app", res.stderr)
        self.assertNotIn("releases page 1", res.stderr)

    def test_nightly_picker_supports_explicit_nonversion_rolling_tag_regex(self):
        url = "https://api.github.com/repos/nzbgetcom/nzbget/releases?per_page=100&page=1"
        res, _ = self._run_picker(
            'af_github_latest_release_json "nzbgetcom/nzbget" "^testing$"',
            {
                url: [
                    {"tag_name": "v26.3", "draft": False, "prerelease": False},
                    {"tag_name": "testing", "draft": False, "prerelease": True, "assets": [{"name": "nzbget-27.0.0-testing-20261216-bin-linux.run"}]},
                ]
            },
            AF_UPDATE_CHANNEL="nightly",
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(json.loads(res.stdout)["tag_name"], "testing")

    def test_stable_release_json_uses_releases_latest_only(self):
        url = "https://api.github.com/repos/example/app/releases/latest"
        res, calls = self._run_picker(
            'af_github_latest_release_json "example/app" "^v[0-9]+_canary_"',
            {url: {"tag_name": "v1.2.3", "draft": False, "prerelease": False}},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(json.loads(res.stdout)["tag_name"], "v1.2.3")
        self.assertEqual(len(calls), 1)
        self.assertIn(url, calls[0])

    def test_github_latest_tag_nightly_and_stable_and_target_version(self):
        # Stable unchanged: uses redirect without calling API
        redirect_url = "https://github.com/example/app/releases/latest"
        res_stable, calls_stable = self._run_picker(
            'github_latest_tag "example/app" "1.0.0"',
            {redirect_url: "https://github.com/example/app/releases/tag/v1.5.0"},
        )
        self.assertEqual(res_stable.returncode, 0, res_stable.stderr)
        self.assertEqual(res_stable.stdout, "1.5.0\n")
        self.assertEqual(len(calls_stable), 1)
        self.assertIn(redirect_url, calls_stable[0])

        # Nightly with 3rd arg TAG_REGEX (strip_v defaults to true)
        api_url = "https://api.github.com/repos/AdguardTeam/AdGuardHome/releases?per_page=100&page=1"
        releases = [
            {"tag_name": "v1.0.2", "draft": False, "prerelease": False},
            {"tag_name": "v1.1.0-b.2", "draft": False, "prerelease": True},
            {"tag_name": "v9.0.0-alpha.1", "draft": False, "prerelease": True},
        ]
        res_nightly, calls_nightly = self._run_picker(
            'github_latest_tag "AdguardTeam/AdGuardHome" "0.107.56" "^v[0-9]+\\.[0-9]+\\.[0-9]+(-b\\.[0-9]+)?$"',
            {api_url: releases},
            AF_UPDATE_CHANNEL="nightly",
        )
        self.assertEqual(res_nightly.returncode, 0, res_nightly.stderr)
        self.assertEqual(res_nightly.stdout, "1.1.0-b.2\n")
        self.assertEqual(len(calls_nightly), 1)

        # Nightly with 4 args: strip_v=false + TAG_REGEX
        res_keep_v, _ = self._run_picker(
            'github_latest_tag "AdguardTeam/AdGuardHome" "0.107.56" "false" "^v[0-9]+\\.[0-9]+\\.[0-9]+(-b\\.[0-9]+)?$"',
            {api_url: releases},
            AF_UPDATE_CHANNEL="nightly",
        )
        self.assertEqual(res_keep_v.returncode, 0, res_keep_v.stderr)
        self.assertEqual(res_keep_v.stdout, "v1.1.0-b.2\n")

        # Nightly with AF_TARGET_VERSION set does not query curl
        res_target, calls_target = self._run_picker(
            'github_latest_tag "AdguardTeam/AdGuardHome" "0.107.56" "^v[0-9]+\\.[0-9]+\\.[0-9]+(-b\\.[0-9]+)?$"',
            {},
            AF_UPDATE_CHANNEL="nightly",
            AF_TARGET_VERSION="v1.1.0-b.1",
        )
        self.assertEqual(res_target.returncode, 0, res_target.stderr)
        self.assertEqual(res_target.stdout, "1.1.0-b.1\n")
        self.assertEqual(calls_target, [])

        # Invalid channel fails closed without querying curl
        res_invalid, calls_invalid = self._run_picker(
            'github_latest_tag "AdguardTeam/AdGuardHome" "0.107.56"',
            {},
            AF_UPDATE_CHANNEL="bogus",
        )
        self.assertNotEqual(res_invalid.returncode, 0)
        self.assertEqual(calls_invalid, [])


class WriteAppVersionChannelTests(_ChannelLibTestCase):
    def setUp(self):
        super().setUp()
        self.receipt = self.root / ".af-version"

    def _write_transition(self, old_ver, new_ver, **env_overrides):
        if old_ver is not None:
            self.receipt.write_text(f"{old_ver}\n")
        return self.run_with_common(
            'write_app_version "$1" "$2"',
            args=(str(self.receipt), new_ver),
            **env_overrides,
        )

    def test_scheme_aware_upgrades_are_accepted(self):
        accepted = (
            ("semver", "1.1.0-b.2", "1.1.0"),
            ("semver", "1.39.0-nightly.20261201", "1.39.0"),
            ("semver", "1.39.0-nightly.20261201", "1.39.0-nightly.20261202"),
            ("semver", "13.4.0-49939552719", "13.4.0"),
            ("semver", "v2.15.0-beta.rc1", "v2.15.0-beta.rc2"),
            ("semver", "v2.15.0-beta.rc2", "v2.15.0"),
            ("semver", "4.0.12.999", "4.0.12.1000"),
            ("semver", "v2.4.1.104_canary_2026-12-05", "v2.4.2.100_canary_2026-12-12"),
            ("pep440", "35.0.4rc3", "35.0.4"),
            ("pep440", "5.2.0RC4", "5.2.0"),
            ("pep440", "5.2.0Beta2", "5.2.0RC4"),
            ("pep440", "2026.12.0b7", "2026.12.0b10"),
            ("pep440", "2026.12.0b10", "2026.12.0"),
            ("pep440", "0.5.0b3.dev102", "0.5.0b3"),
            ("synthetic_commit", f"1.5.3-{SHA_A}", f"1.5.3-{SHA_B}"),
            ("synthetic_commit", f"1.5.3-{SHA_A}", f"1.5.4-{SHA_B}"),
            ("synthetic_commit", f"1.5.3-{SHA_A}", "1.5.3"),
            ("synthetic_commit", "0.0.0-master.a4c37f4", "0.0.0-master.ac93213"),
            ("commit", SHA_A, SHA_B),
            ("commit", SHA_DIGITS, SHA_B),
            ("debian", "0.10.2~3770", "0.10.2"),
            ("date", "2026120716+deb12", "2026121421+deb12"),
        )
        for scheme, old_ver, new_ver in accepted:
            with self.subTest(scheme=scheme, old=old_ver, new=new_ver):
                res = self._write_transition(old_ver, new_ver, AF_VERSION_SCHEME=scheme)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(self.receipt.read_text().strip(), new_ver)

    def test_scheme_aware_real_downgrades_are_rejected(self):
        rejected = (
            ("semver", "1.1.0", "1.1.0-b.2"),
            ("semver", "1.39.0", "1.39.0-nightly.20261201"),
            ("semver", "1.1.0-b.3", "1.1.0-b.2"),
            ("semver", "1.2.0", "1.1.0"),
            ("semver", "4.0.14.2938", "4.0.12.2823"),
            ("semver", "v2.4.2.100_canary_2026-12-12", "v2.4.1.104_canary_2026-12-05"),
            ("pep440", "35.0.4", "35.0.4rc3"),
            ("pep440", "5.2.0", "5.2.0RC4"),
            ("pep440", "5.2.0RC4", "5.2.0Beta2"),
            ("pep440", "2026.12.0b10", "2026.12.0b7"),
            ("synthetic_commit", f"1.5.3-{SHA_A}", f"1.5.2-{SHA_B}"),
            ("synthetic_commit", "1.5.3", f"1.5.3-{SHA_A}"),
            ("debian", "0.10.2", "0.10.2~3770"),
            ("date", "2026121421+deb12", "12.4+deb12"),
            ("date", "2026121421+deb12", "2026120716+deb12"),
        )
        for scheme, old_ver, new_ver in rejected:
            with self.subTest(scheme=scheme, old=old_ver, new=new_ver):
                res = self._write_transition(old_ver, new_ver, AF_VERSION_SCHEME=scheme)
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn(f"Refusing to downgrade {self.receipt} from {old_ver} to {new_ver}", res.stderr)
                self.assertEqual(self.receipt.read_text().strip(), old_ver)

    def test_sha_to_semver_and_semver_to_sha_require_channel_switch(self):
        pairs = (
            ("commit", SHA_A, "1.2.3"),
            ("commit", "1.2.3", SHA_A),
            ("semver", SHA_A, "1.2.3"),
            ("semver", "1.2.3", SHA_A),
            ("pep440", SHA_A, "35.0.4"),
            ("synthetic_commit", SHA_A, f"1.5.3-{SHA_B}"),
            (None, SHA_A, "1.2.3"),
            (None, "1.2.3", SHA_A),
        )
        for scheme, old_ver, new_ver in pairs:
            with self.subTest(mode="blocked", scheme=scheme, old=old_ver, new=new_ver):
                res = self._write_transition(old_ver, new_ver, AF_VERSION_SCHEME=scheme)
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(self.receipt.read_text().strip(), old_ver)

            with self.subTest(mode="channel_switch", scheme=scheme, old=old_ver, new=new_ver):
                res = self._write_transition(
                    old_ver, new_ver, AF_VERSION_SCHEME=scheme, AF_CHANNEL_SWITCH="1"
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn("Channel switch", res.stderr)
                self.assertEqual(self.receipt.read_text().strip(), new_ver)

    def test_invalid_version_scheme_fails_closed(self):
        res = self._write_transition("1.0.0", "2.0.0", AF_VERSION_SCHEME="calver")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("Unsupported AF_VERSION_SCHEME", res.stderr)
        self.assertEqual(self.receipt.read_text().strip(), "1.0.0")

    def test_unchanged_legacy_behaviour_when_no_new_variables_are_set(self):
        # Legacy dpkg treats 1.1.0-b.2 as having a Debian revision > empty revision 1.1.0
        res_pre = self._write_transition("1.1.0-b.2", "1.1.0")
        self.assertNotEqual(res_pre.returncode, 0)
        self.assertEqual(self.receipt.read_text().strip(), "1.1.0-b.2")

        # Legacy still allows normal dpkg upgrade and SHA -> SHA
        res_up = self._write_transition("1.0.0", "1.1.0")
        self.assertEqual(res_up.returncode, 0, res_up.stderr)
        self.assertEqual(res_up.stderr, "")
        self.assertEqual(self.receipt.read_text().strip(), "1.1.0")

        res_sha = self._write_transition(SHA_A, SHA_B)
        self.assertEqual(res_sha.returncode, 0, res_sha.stderr)
        self.assertEqual(self.receipt.read_text().strip(), SHA_B)

        # AF_ALLOW_DOWNGRADE=1 still bypasses everything silently
        res_allow = self._write_transition("2.0.0", "1.0.0", AF_ALLOW_DOWNGRADE="1")
        self.assertEqual(res_allow.returncode, 0, res_allow.stderr)
        self.assertEqual(res_allow.stderr, "")
        self.assertEqual(self.receipt.read_text().strip(), "1.0.0")

    def test_channel_switch_refuses_comparable_downgrade_on_install_without_target(self):
        cases = (
            ("semver", "27.1.0-nightly.20261221", "26.12.0"),
            ("semver", "27.1.0", "27.1.0-nightly.20261221"),
            ("pep440", "35.0.4", "35.0.4rc3"),
            ("pep440", "2026.12.0b10", "2026.11.3"),
            ("debian", "0.10.2~3770", "0.10.1"),
            ("debian", "0.10.2", "0.10.2~3770"),
            (None, "2.0.0", "1.0.0"),
        )
        for scheme, old_ver, new_ver in cases:
            for action in ("install", "", "update"):
                with self.subTest(scheme=scheme, action=action, old=old_ver, new=new_ver):
                    extra = {"AF_CHANNEL_SWITCH": "1"}
                    if action:
                        extra["AF_PACKAGE_ACTION"] = action
                    res = self._write_transition(old_ver, new_ver, AF_VERSION_SCHEME=scheme, **extra)
                    self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                    self.assertIn(f"Refusing to downgrade {self.receipt} from {old_ver} to {new_ver}", res.stderr)
                    self.assertEqual(self.receipt.read_text().strip(), old_ver)

            # Mismatched AF_TARGET_VERSION does NOT authorize a comparable downgrade on install.
            with self.subTest(scheme=scheme, action="install_mismatched_target", old=old_ver, new=new_ver):
                res = self._write_transition(
                    old_ver,
                    new_ver,
                    AF_VERSION_SCHEME=scheme,
                    AF_CHANNEL_SWITCH="1",
                    AF_PACKAGE_ACTION="install",
                    AF_TARGET_VERSION="99.99.99",
                )
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(self.receipt.read_text().strip(), old_ver)

            # Reinstall to nightly is NOT a catalog-withdrawal exception and must refuse downgrades.
            with self.subTest(scheme=scheme, action="reinstall_nightly", old=old_ver, new=new_ver):
                res = self._write_transition(
                    old_ver,
                    new_ver,
                    AF_VERSION_SCHEME=scheme,
                    AF_CHANNEL_SWITCH="1",
                    AF_PACKAGE_ACTION="reinstall",
                    AF_UPDATE_CHANNEL="nightly",
                )
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(self.receipt.read_text().strip(), old_ver)

    def test_channel_switch_allows_update_with_matching_target_and_withdrawal_reinstall(self):
        # 1. Update-check-sanctioned switch with matching AF_TARGET_VERSION (comparable upgrade,
        #    comparable sanctioned target, v-prefixed target, and incomparable sideways move).
        update_cases = (
            ("semver", "27.1.0-nightly.20261221", "27.1.0", "27.1.0"),
            ("semver", "27.1.0-nightly.20261221", "27.1.0", "v27.1.0"),
            ("semver", "27.1.0-nightly.20261221", "26.12.0", "v26.12.0"),
            ("semver", "27.1.0-nightly.20261221", "26.12.0", "release-26.12.0"),
            ("pep440", "35.0.4rc3", "35.0.4", "35.0.4"),
            ("debian", "0.10.2~3770", "0.10.1", "0.10.1"),
            ("debian", "0.10.2~3770", "0.10.1", "v0.10.1"),
            ("commit", SHA_A, "2.5.0", "v2.5.0"),
            ("commit", "2.5.0", SHA_A, SHA_A),
            ("date", "2026121421+deb12", "12.4+deb12", "12.4+deb12"),
            ("synthetic_commit", f"1.5.3-{SHA_A}", "1.5.2-1", "1.5.2-1"),
        )
        for scheme, old_ver, new_ver, target in update_cases:
            with self.subTest(mode="update_target", scheme=scheme, old=old_ver, new=new_ver):
                res = self._write_transition(
                    old_ver,
                    new_ver,
                    AF_VERSION_SCHEME=scheme,
                    AF_CHANNEL_SWITCH="1",
                    AF_PACKAGE_ACTION="update",
                    AF_TARGET_VERSION=target,
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn("Channel switch", res.stderr)
                self.assertEqual(self.receipt.read_text().strip(), new_ver)

        # Mismatched AF_TARGET_VERSION on update does NOT authorize a comparable downgrade.
        res_mismatch = self._write_transition(
            "27.1.0-nightly.20261221",
            "26.12.0",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="27.1.0",
        )
        self.assertNotEqual(res_mismatch.returncode, 0)
        self.assertEqual(self.receipt.read_text().strip(), "27.1.0-nightly.20261221")

        # 2. Catalog-withdrawal reinstall (AF_PACKAGE_ACTION=reinstall, stable, no target,
        #    both with AF_VERSION_SCHEME removed as sent by runner and with explicit schemes).
        withdrawal_cases = (
            (None, "27.1.0-nightly.20261221", "26.12.0"),
            ("semver", "27.1.0-nightly.20261221", "26.12.0"),
            ("pep440", "2026.12.0b10", "2026.11.3"),
            ("debian", "0.10.2~3770", "0.10.1"),
        )
        for scheme, old_ver, new_ver in withdrawal_cases:
            with self.subTest(mode="withdrawal_reinstall", scheme=scheme, old=old_ver, new=new_ver):
                res = self._write_transition(
                    old_ver,
                    new_ver,
                    AF_VERSION_SCHEME=scheme,
                    AF_CHANNEL_SWITCH="1",
                    AF_PACKAGE_ACTION="reinstall",
                    AF_UPDATE_CHANNEL="stable",
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn("Channel switch", res.stderr)
                self.assertEqual(self.receipt.read_text().strip(), new_ver)

    def test_channel_switch_preserves_unparseable_and_incomparable_transitions(self):
        cases = (
            ("semver", "custom-nightly", "1.0.0"),
            ("semver", "2.0.0", "custom-nightly"),
            ("pep440", "nightly-dev-build", "35.0.4"),
            ("debian", "custom-nightly", "1.0.0"),
            (None, "custom-nightly", "1.0.0"),
            (None, "2.0.0", "custom-nightly"),
            ("date", "2026121421+deb12", "12.4+deb12"),
            ("synthetic_commit", f"1.5.3-{SHA_A}", "1.5.2-1"),
        )
        for scheme, old_ver, new_ver in cases:
            with self.subTest(scheme=scheme, old=old_ver, new=new_ver):
                res = self._write_transition(
                    old_ver,
                    new_ver,
                    AF_VERSION_SCHEME=scheme,
                    AF_CHANNEL_SWITCH="1",
                    AF_PACKAGE_ACTION="install",
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn("Channel switch", res.stderr)
                self.assertEqual(self.receipt.read_text().strip(), new_ver)


class AptChannelSwitchDowngradeTests(unittest.TestCase):
    def test_channel_switch_allows_apt_downgrade_only_for_managed_package(self):
        repo = {
            "jellyfin": ["2026121421+deb12", "12.4+deb12"],
            "jellyfin-server": ["2026121421+deb12", "12.4+deb12"],
            "curl": ["8.0.0-1"],
        }
        installed = {"jellyfin": "2026121421+deb12", "jellyfin-server": "2026121421+deb12"}
        with SyntheticAptEnvironment(repo, installed=installed) as env:
            receipt = env.root / "var/lib/jellyfin/.af-version"
            receipt.write_text("2026121421+deb12\n")

            # Without AF_CHANNEL_SWITCH=1, switching date -> 12.4+deb12 is refused
            res_blocked = env.run_bash(
                f"""
                PACKAGE_NAME="jellyfin"
                begin_state_transaction "jellyfin" 0 "/" "{env.root}/var/lib/jellyfin"
                prepare_apt_package_transaction "{receipt}" jellyfin jellyfin-server
                """,
                extra_env={"AF_TARGET_VERSION": "12.4+deb12", "AF_VERSION_SCHEME": "date"},
            )
            self.assertNotEqual(res_blocked.returncode, 0)
            self.assertEqual(receipt.read_text().strip(), "2026121421+deb12")

            # With AF_CHANNEL_SWITCH=1, prerequisite install does NOT get --allow-downgrades,
            # while managed jellyfin install DOES get --allow-downgrades and succeeds.
            res_switch = env.run_bash(
                f"""
                PACKAGE_NAME="jellyfin"
                begin_state_transaction "jellyfin" 0 "/" "{env.root}/var/lib/jellyfin"
                prepare_apt_package_transaction "{receipt}" jellyfin jellyfin-server
                apt-get install -y -qq curl
                apt-get install -y -qq jellyfin
                JF_VER="$(resolve_installed_apt_package_version jellyfin)"
                systemctl start jellyfin
                queue_app_version "{receipt}" "$JF_VER"
                commit_app_versions
                INSTALL_COMMITTED=true
                """,
                extra_env={
                    "AF_TARGET_VERSION": "12.4+deb12",
                    "AF_VERSION_SCHEME": "date",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(res_switch.returncode, 0, res_switch.stdout + res_switch.stderr)
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            curl_cmd = [c for c in install_cmds if "curl" in c][0]
            jf_cmd = [c for c in install_cmds if any(a.startswith("jellyfin=") for a in c)][0]
            self.assertNotIn("--allow-downgrades", curl_cmd)
            self.assertIn("--allow-downgrades", jf_cmd)
            self.assertEqual(jf_cmd.count("--allow-downgrades"), 1)
            self.assertEqual(receipt.read_text().strip(), "12.4+deb12")

    def test_channel_switch_allows_grafana_build_to_stable_downgrade(self):
        repo = {"grafana": ["13.4.0-49939552719", "13.4.0"]}
        installed = {"grafana": "13.4.0-49939552719"}
        with SyntheticAptEnvironment(repo, installed=installed) as env:
            receipt = env.root / "var/lib/grafana/.af-version"
            receipt.write_text("13.4.0-49939552719\n")

            # Without AF_CHANNEL_SWITCH=1, APT package-manager downgrade check refuses 13.4.0-49939552719 -> 13.4.0
            res_blocked = env.run_bash(
                f"""
                PACKAGE_NAME="grafana"
                begin_state_transaction "grafana-server" 0 "/" "{env.root}/var/lib/grafana"
                prepare_apt_package_transaction "{receipt}" grafana
                """,
                extra_env={"AF_TARGET_VERSION": "13.4.0", "AF_VERSION_SCHEME": "semver"},
            )
            self.assertNotEqual(res_blocked.returncode, 0)
            self.assertIn("Refusing to downgrade APT package grafana", res_blocked.stderr)

            # With AF_CHANNEL_SWITCH=1, prepare_apt_package_transaction and apt-get allow it
            res_switch = env.run_bash(
                f"""
                PACKAGE_NAME="grafana"
                begin_state_transaction "grafana-server" 0 "/" "{env.root}/var/lib/grafana"
                prepare_apt_package_transaction "{receipt}" grafana
                apt-get install -y -qq grafana
                GRAF_VER="$(resolve_installed_apt_package_version grafana)"
                systemctl start grafana-server
                queue_app_version "{receipt}" "$GRAF_VER"
                commit_app_versions
                INSTALL_COMMITTED=true
                """,
                extra_env={
                    "AF_TARGET_VERSION": "13.4.0",
                    "AF_VERSION_SCHEME": "semver",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(res_switch.returncode, 0, res_switch.stdout + res_switch.stderr)
            install_cmd = [c for c in env.commands() if c[:2] == ["apt-get", "install"]][-1]
            self.assertIn("--allow-downgrades", install_cmd)
            self.assertIn("grafana=13.4.0", install_cmd)
            self.assertEqual(receipt.read_text().strip(), "13.4.0")

    def test_channel_switch_allows_local_deb_downgrade_without_duplicate_flag(self):
        repo = {"grafana": ["13.4.0-49939552719", "13.4.0"]}
        installed = {"grafana": "13.4.0-49939552719"}
        with SyntheticAptEnvironment(repo, installed=installed) as env:
            receipt = env.root / "var/lib/grafana/.af-version"
            receipt.write_text("13.4.0-49939552719\n")
            deb_file = env.root / "tmp/grafana_13.4.0_amd64.deb"
            deb_file.write_bytes(b"fake-deb")

            res = env.run_bash(
                f"""
                PACKAGE_NAME="grafana"
                begin_state_transaction "grafana-server" 0 "/" "{env.root}/var/lib/grafana"
                prepare_apt_package_transaction --local-deb "{receipt}" grafana
                apt-get install -y -qq "{deb_file}"
                apt-get install -y -qq --allow-downgrades "{deb_file}"
                INSTALL_COMMITTED=true
                """,
                extra_env={
                    "AF_CHANNEL_SWITCH": "1",
                    "AF_PACKAGE_ACTION": "reinstall",
                    "AF_UPDATE_CHANNEL": "stable",
                },
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            self.assertEqual(len(install_cmds), 2)
            self.assertEqual(install_cmds[0].count("--allow-downgrades"), 1)
            self.assertEqual(install_cmds[1].count("--allow-downgrades"), 1)

    def test_channel_switch_install_refuses_apt_downgrade_and_omits_allow_downgrades_flag(self):
        repo = {
            "grafana": ["13.4.0-49939552719", "13.3.0"],
            "curl": ["8.0.0-1"],
        }
        installed = {"grafana": "13.4.0-49939552719"}
        with SyntheticAptEnvironment(repo, installed=installed) as env:
            receipt = env.root / "var/lib/grafana/.af-version"
            receipt.write_text("13.4.0-49939552719\n")

            # 1. Explicit install + AF_CHANNEL_SWITCH=1 without target must NOT inject --allow-downgrades
            #    and queue_app_version refuses downgrading the receipt to older stable 13.3.0.
            res_install_no_target = env.run_bash(
                f"""
                PACKAGE_NAME="grafana"
                begin_state_transaction "grafana-server" 0 "/" "{env.root}/var/lib/grafana"
                prepare_apt_package_transaction "{receipt}" grafana
                apt-get install -y -qq grafana
                queue_app_version "{receipt}" "13.3.0"
                """,
                extra_env={
                    "AF_PACKAGE_ACTION": "install",
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_VERSION_SCHEME": "semver",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertNotEqual(res_install_no_target.returncode, 0)
            self.assertIn("Refusing to downgrade", res_install_no_target.stderr)
            forward_install_cmds = [
                c for c in env.commands()
                if c[:2] == ["apt-get", "install"] and "grafana" in c
            ]
            self.assertTrue(forward_install_cmds)
            self.assertNotIn("--allow-downgrades", forward_install_cmds[0])
            self.assertEqual(receipt.read_text().strip(), "13.4.0-49939552719")

            # 2. Reinstall to nightly + AF_CHANNEL_SWITCH=1 without target also omits --allow-downgrades.
            res_reinstall_nightly = env.run_bash(
                f"""
                PACKAGE_NAME="grafana"
                begin_state_transaction "grafana-server" 0 "/" "{env.root}/var/lib/grafana"
                prepare_apt_package_transaction "{receipt}" grafana
                apt-get install -y -qq grafana
                INSTALL_COMMITTED=true
                """,
                extra_env={
                    "AF_PACKAGE_ACTION": "reinstall",
                    "AF_UPDATE_CHANNEL": "nightly",
                    "AF_VERSION_SCHEME": "semver",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(res_reinstall_nightly.returncode, 0, res_reinstall_nightly.stdout + res_reinstall_nightly.stderr)
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            self.assertNotIn("--allow-downgrades", install_cmds[-1])

            # 3. Catalog-withdrawal reinstall (AF_PACKAGE_ACTION=reinstall, stable, AF_VERSION_SCHEME unset)
            #    DOES inject --allow-downgrades for the managed package (not curl) and accepts the older receipt.
            res_withdrawal = env.run_bash(
                f"""
                PACKAGE_NAME="grafana"
                begin_state_transaction "grafana-server" 0 "/" "{env.root}/var/lib/grafana"
                prepare_apt_package_transaction "{receipt}" grafana
                apt-get install -y -qq curl
                apt-get install -y -qq grafana=13.3.0
                systemctl start grafana-server
                queue_app_version "{receipt}" "13.3.0"
                commit_app_versions
                INSTALL_COMMITTED=true
                """,
                extra_env={
                    "AF_PACKAGE_ACTION": "reinstall",
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(res_withdrawal.returncode, 0, res_withdrawal.stdout + res_withdrawal.stderr)
            withdrawal_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]][-2:]
            self.assertNotIn("--allow-downgrades", withdrawal_cmds[0])
            self.assertIn("--allow-downgrades", withdrawal_cmds[1])
            self.assertEqual(receipt.read_text().strip(), "13.3.0")

            # 4. Incomparable scheme (date) on explicit install with AF_CHANNEL_SWITCH=1 and no target
            #    must also omit --allow-downgrades (install/reinstall exclusion in APT helper).
            res_install_date = env.run_bash(
                f"""
                PACKAGE_NAME="grafana"
                begin_state_transaction "grafana-server" 0 "/" "{env.root}/var/lib/grafana"
                prepare_apt_package_transaction "{receipt}" grafana
                apt-get install -y -qq grafana
                INSTALL_COMMITTED=true
                """,
                extra_env={
                    "AF_PACKAGE_ACTION": "install",
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_VERSION_SCHEME": "date",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(res_install_date.returncode, 0, res_install_date.stdout + res_install_date.stderr)
            install_date_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            self.assertNotIn("--allow-downgrades", install_date_cmds[-1])


if __name__ == "__main__":
    unittest.main()
