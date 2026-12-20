"""Tests for file-based GitHub release metadata transport in download_file."""

import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest


ROOT = Path(__file__).resolve().parents[1]
LOGGING_LIB = ROOT / "packages/lib/logging_archives.sh"
STATE_DOWNLOADS_LIB = ROOT / "packages/lib/state_downloads.sh"

LARGE_BODY_BYTES = 165_000
SAMPLE_URL = "https://github.com/MediaBrowser/Emby.Releases/releases/download/4.10.3.0/emby-server-deb_4.10.3.0_amd64.deb"
SAMPLE_ASSET = "emby-server-deb_4.10.3.0_amd64.deb"


def _build_large_release_json(url: str, asset_name: str, digest_hex: str, *, extra_assets=None) -> str:
    """Build a synthetic GitHub release payload exceeding Linux MAX_ARG_STRLEN (128 KiB)."""
    # Include format/escape characters (%s, backslashes, quotes) to ensure printf '%s' is literal.
    chunk = "Release notes %s \\n \"quoted\" entry - "
    body = (chunk * ((LARGE_BODY_BYTES // len(chunk)) + 1))[:LARGE_BODY_BYTES]
    assets = [
        {
            "name": asset_name,
            "browser_download_url": url,
            "digest": f"sha256:{digest_hex}",
        }
    ]
    if extra_assets:
        assets.extend(extra_assets)
    payload = json.dumps(
        {
            "tag_name": "4.10.3.0",
            "name": "4.10.3.0",
            "body": body,
            "assets": assets,
        }
    )
    assert len(payload.encode("utf-8")) > 131_072
    return payload


class ReleaseJsonFileTransportTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-release-json-test-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        self.tmp_dir = self.root / "tmp"
        self.scratch_root = self.root / "scratch-root"
        self.log_dir = self.root / "logs"
        self.out_dir = self.root / "out"
        for directory in (self.tmp_dir, self.scratch_root, self.log_dir, self.out_dir):
            directory.mkdir(parents=True, exist_ok=True)

        self.fixture_bytes = b"AetherFlow-synthetic-release-artifact-payload\n\x00\x01\x02\x03"
        self.fixture_file = self.root / "fixture.bin"
        self.fixture_file.write_bytes(self.fixture_bytes)
        self.fixture_sha256 = hashlib.sha256(self.fixture_bytes).hexdigest()
        self.wrong_sha256 = "0" * 64 if self.fixture_sha256 != "0" * 64 else "1" * 64

    def _hermetic_env(self, **extra):
        """Build a clean environment with no host checksum/release/TMPDIR leakage."""
        preserved_path = os.environ.get("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        env = {
            "PATH": preserved_path,
            "HOME": str(self.root),
            "TMPDIR": str(self.tmp_dir),
            "AF_JOB_SCRATCH_ROOT": str(self.scratch_root),
            "LOGFILE": str(self.log_dir / "install.log"),
            "AF_REQUIRE_DOWNLOAD_SHA256": "1",
            "LC_ALL": "C.UTF-8",
        }
        for key, value in extra.items():
            if value is None:
                env.pop(key, None)
            else:
                env[key] = str(value)
        return env

    def _run_bash(self, body: str, *, env_overrides=None, timeout: int = 30) -> subprocess.CompletedProcess:
        script = (
            "set -euo pipefail\n"
            f'source "{LOGGING_LIB}"\n'
            f'source "{STATE_DOWNLOADS_LIB}"\n'
            + body
        )
        return subprocess.run(
            ["bash", "-c", script],
            env=self._hermetic_env(**(env_overrides or {})),
            capture_output=True,
            text=True,
            timeout=timeout,
        )

    def _curl_stub_snippet(self, expected_url_var: str = "TARGET_URL", record_meta: bool = False) -> str:
        """Return a bash curl() stub that serves only the expected URL from FIXTURE_FILE."""
        record_lines = ""
        if record_meta:
            record_lines = r'''
    printf '%s\n' "${AF_RELEASE_JSON_FILE:-}" > "$META_PATH_RECORD"
    if [[ -n "${AF_RELEASE_JSON_FILE:-}" && -e "$AF_RELEASE_JSON_FILE" ]]; then
        stat -c '%a' "$AF_RELEASE_JSON_FILE" > "$META_MODE_RECORD"
    else
        printf 'NONE\n' > "$META_MODE_RECORD"
    fi
    python3 -I -c 'import os; print("PRESENT" if "RELEASE_JSON" in os.environ else "ABSENT")' > "$META_ENV_RECORD"
'''
        return (
            "curl() {\n"
            '    local out="" url="" arg="" prev=""\n'
            '    for arg in "$@"; do\n'
            '        if [[ "$prev" == "-o" || "$prev" == "--output" ]]; then\n'
            '            out="$arg"\n'
            '        fi\n'
            '        case "$arg" in\n'
            '            http://*|https://*) url="$arg" ;;\n'
            '        esac\n'
            '        prev="$arg"\n'
            '    done\n'
            + record_lines
            + f'    if [[ "$url" == "${expected_url_var}" && -n "$out" ]]; then\n'
            '        cp -- "$FIXTURE_FILE" "$out"\n'
            '        return 0\n'
            '    fi\n'
            '    return 22\n'
            "}\n"
        )

    def test_af_logged_large_release_json_succeeds_and_verifies_bytes(self):
        json_file = self.root / "good-release.json"
        json_file.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256),
            encoding="utf-8",
        )
        dest = self.out_dir / "emby.deb"
        log_file = self.log_dir / "af-logged-good.log"

        res = self._run_bash(
            self._curl_stub_snippet()
            + r'''
BIG_JSON="$(<"$JSON_FIXTURE")"
af_logged download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_FILE" "emby"
''',
            env_overrides={
                "LOGFILE": str(log_file),
                "JSON_FIXTURE": str(json_file),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_FILE": str(dest),
            },
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(dest.read_bytes(), self.fixture_bytes)
        self.assertTrue(log_file.is_file(), "af_logged should create and lock the temp logfile")
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

    def test_af_logged_large_release_json_wrong_digest_fails_closed(self):
        json_file = self.root / "bad-release.json"
        json_file.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.wrong_sha256),
            encoding="utf-8",
        )
        dest = self.out_dir / "emby-bad.deb"
        log_file = self.log_dir / "af-logged-bad.log"

        res = self._run_bash(
            self._curl_stub_snippet()
            + r'''
BIG_JSON="$(<"$JSON_FIXTURE")"
af_logged download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_FILE" "emby"
''',
            env_overrides={
                "LOGFILE": str(log_file),
                "JSON_FIXTURE": str(json_file),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_FILE": str(dest),
            },
        )
        self.assertNotEqual(res.returncode, 0, "Wrong digest in release JSON must fail verification")
        combined = res.stdout + res.stderr + (log_file.read_text(encoding="utf-8") if log_file.is_file() else "")
        self.assertIn("SHA-256 digest mismatch", combined)
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

    @unittest.skipUnless(sys.platform.startswith("linux"), "MAX_ARG_STRLEN E2BIG control is Linux-specific")
    def test_negative_control_old_env_pattern_hits_argument_list_too_long(self):
        json_file = self.root / "e2big-release.json"
        json_file.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256),
            encoding="utf-8",
        )
        dest = self.out_dir / "emby-e2big.deb"
        log_file = self.log_dir / "af-logged-e2big.log"

        res = self._run_bash(
            self._curl_stub_snippet()
            + r'''
BIG_JSON="$(<"$JSON_FIXTURE")"
RELEASE_JSON="$BIG_JSON" af_logged download_file "$TARGET_URL" "$DEST_FILE" "emby"
''',
            env_overrides={
                "LOGFILE": str(log_file),
                "JSON_FIXTURE": str(json_file),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_FILE": str(dest),
            },
        )
        self.assertNotEqual(res.returncode, 0, "Legacy env-exported >128 KiB RELEASE_JSON via af_logged must fail")
        combined = res.stdout + res.stderr + (log_file.read_text(encoding="utf-8") if log_file.is_file() else "")
        self.assertIn("Argument list too long", combined)

    def test_legacy_direct_download_file_succeeds_verifies_and_preserves_caller_global(self):
        good_json_file = self.root / "legacy-good.json"
        good_json_file.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256),
            encoding="utf-8",
        )
        bad_json_file = self.root / "legacy-bad.json"
        bad_json_file.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.wrong_sha256),
            encoding="utf-8",
        )
        dest_ok = self.out_dir / "legacy-ok.deb"
        dest_bad = self.out_dir / "legacy-bad.deb"
        meta_path = self.root / "legacy-meta-path"
        meta_mode = self.root / "legacy-meta-mode"
        meta_env = self.root / "legacy-meta-env"

        res = self._run_bash(
            self._curl_stub_snippet(record_meta=True)
            + r'''
BIG_GOOD="$(<"$GOOD_JSON_FIXTURE")"
BIG_BAD="$(<"$BAD_JSON_FIXTURE")"

# 1. Direct prefix-assigned >128 KiB RELEASE_JSON with no global set succeeds and does not leak to child env.
RELEASE_JSON="$BIG_GOOD" download_file "$TARGET_URL" "$DEST_OK" "emby"
if [[ -v RELEASE_JSON ]]; then
    echo "UNEXPECTED_GLOBAL_AFTER_UNSET" >&2
    exit 1
fi

# 2. Direct prefix-assigned >128 KiB RELEASE_JSON with wrong digest fails closed (proves digest was checked).
if RELEASE_JSON="$BIG_BAD" download_file "$TARGET_URL" "$DEST_BAD" "emby"; then
    echo "EXPECTED_BAD_DIGEST_TO_FAIL" >&2
    exit 1
fi

# 3. Unexported caller global is preserved untouched after prefix-assigned call.
RELEASE_JSON="caller-unexported-global"
RELEASE_JSON="$BIG_GOOD" download_file "$TARGET_URL" "$DEST_OK" "emby"
[[ "$RELEASE_JSON" == "caller-unexported-global" ]] || { echo "UNEXPORTED_GLOBAL_CLOBBERED" >&2; exit 1; }
decl_unexp="$(declare -p RELEASE_JSON)"
[[ "$decl_unexp" == "declare -- "* ]] || { echo "UNEXPORTED_ATTR_CHANGED: $decl_unexp" >&2; exit 1; }

# 4. Exported caller global is also preserved untouched (both value and -x attribute).
export RELEASE_JSON="caller-exported-global"
RELEASE_JSON="$BIG_GOOD" download_file "$TARGET_URL" "$DEST_OK" "emby"
[[ "$RELEASE_JSON" == "caller-exported-global" ]] || { echo "EXPORTED_GLOBAL_CLOBBERED" >&2; exit 1; }
decl_exp="$(declare -p RELEASE_JSON)"
[[ "$decl_exp" == "declare -x "* ]] || { echo "EXPORTED_ATTR_CHANGED: $decl_exp" >&2; exit 1; }
''',
            env_overrides={
                "GOOD_JSON_FIXTURE": str(good_json_file),
                "BAD_JSON_FIXTURE": str(bad_json_file),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_OK": str(dest_ok),
                "DEST_BAD": str(dest_bad),
                "META_PATH_RECORD": str(meta_path),
                "META_MODE_RECORD": str(meta_mode),
                "META_ENV_RECORD": str(meta_env),
            },
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(dest_ok.read_bytes(), self.fixture_bytes)

        # Also explicitly check child env absence on a standalone prefix-assigned call.
        env_check = self._run_bash(
            self._curl_stub_snippet(record_meta=True)
            + r'''
BIG_GOOD="$(<"$GOOD_JSON_FIXTURE")"
RELEASE_JSON="$BIG_GOOD" download_file "$TARGET_URL" "$DEST_OK" "emby"
''',
            env_overrides={
                "GOOD_JSON_FIXTURE": str(good_json_file),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_OK": str(dest_ok),
                "META_PATH_RECORD": str(meta_path),
                "META_MODE_RECORD": str(meta_mode),
                "META_ENV_RECORD": str(meta_env),
            },
        )
        self.assertEqual(env_check.returncode, 0, env_check.stdout + env_check.stderr)
        self.assertEqual(meta_env.read_text(encoding="utf-8").strip(), "ABSENT")

    def test_temp_file_mode_0600_and_cleanup_on_success_and_failure(self):
        good_json = self.root / "mode-good.json"
        good_json.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256),
            encoding="utf-8",
        )
        bad_json = self.root / "mode-bad.json"
        bad_json.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.wrong_sha256),
            encoding="utf-8",
        )
        meta_path = self.root / "tmp-path"
        meta_mode = self.root / "tmp-mode"
        meta_env = self.root / "tmp-env"

        # Success path with wide-open outer umask 0000: temp file must still be 0600 and cleaned up.
        res_ok = self._run_bash(
            self._curl_stub_snippet(record_meta=True)
            + r'''
umask 000
BIG_JSON="$(<"$JSON_FIXTURE")"
download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_FILE" "emby"
[[ "$(umask)" == "0000" ]] || { echo "OUTER_UMASK_MUTATED=$(umask)" >&2; exit 1; }
''',
            env_overrides={
                "JSON_FIXTURE": str(good_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_FILE": str(self.out_dir / "mode-ok.deb"),
                "META_PATH_RECORD": str(meta_path),
                "META_MODE_RECORD": str(meta_mode),
                "META_ENV_RECORD": str(meta_env),
            },
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        recorded_ok = Path(meta_path.read_text(encoding="utf-8").strip())
        self.assertEqual(meta_mode.read_text(encoding="utf-8").strip(), "600")
        self.assertEqual(meta_env.read_text(encoding="utf-8").strip(), "ABSENT")
        self.assertEqual(recorded_ok.parent, self.scratch_root)
        self.assertFalse(recorded_ok.exists(), "Temp release JSON file must be deleted after success")
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

        # Failure path (wrong digest): temp file must still be 0600 while in use and deleted afterwards.
        res_bad = self._run_bash(
            self._curl_stub_snippet(record_meta=True)
            + r'''
umask 000
BIG_JSON="$(<"$JSON_FIXTURE")"
download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_FILE" "emby"
''',
            env_overrides={
                "JSON_FIXTURE": str(bad_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_FILE": str(self.out_dir / "mode-bad.deb"),
                "META_PATH_RECORD": str(meta_path),
                "META_MODE_RECORD": str(meta_mode),
                "META_ENV_RECORD": str(meta_env),
            },
        )
        self.assertNotEqual(res_bad.returncode, 0)
        recorded_bad = Path(meta_path.read_text(encoding="utf-8").strip())
        self.assertEqual(meta_mode.read_text(encoding="utf-8").strip(), "600")
        self.assertEqual(meta_env.read_text(encoding="utf-8").strip(), "ABSENT")
        self.assertEqual(recorded_bad.parent, self.scratch_root)
        self.assertFalse(recorded_bad.exists(), "Temp release JSON file must be deleted after verification failure")
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

        # Failure path (curl returns 22): exit status 22 is preserved and temp file is deleted.
        res_curl_fail = self._run_bash(
            self._curl_stub_snippet(record_meta=True)
            + r'''
BIG_JSON="$(<"$JSON_FIXTURE")"
download_file_with_release_json "$BIG_JSON" "https://github.com/example/repo/releases/download/v1/missing.deb" "$DEST_FILE" "emby"
''',
            env_overrides={
                "JSON_FIXTURE": str(good_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_FILE": str(self.out_dir / "mode-curl-fail.deb"),
                "META_PATH_RECORD": str(meta_path),
                "META_MODE_RECORD": str(meta_mode),
                "META_ENV_RECORD": str(meta_env),
            },
        )
        self.assertEqual(res_curl_fail.returncode, 22)
        recorded_curl_fail = Path(meta_path.read_text(encoding="utf-8").strip())
        self.assertFalse(recorded_curl_fail.exists(), "Temp release JSON file must be deleted after curl failure")
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

    def test_release_json_file_missing_or_non_regular_fails_closed(self):
        valid_json = self.root / "real-release.json"
        valid_json.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256),
            encoding="utf-8",
        )
        symlink_json = self.root / "symlink-release.json"
        symlink_json.symlink_to(valid_json)
        dir_target = self.root / "dir-as-json"
        dir_target.mkdir()
        missing_target = self.root / "does-not-exist.json"
        unreadable_target = self.root / "unreadable-release.json"
        unreadable_target.write_text(valid_json.read_text(encoding="utf-8"), encoding="utf-8")
        unreadable_target.chmod(0o000)
        self.addCleanup(lambda: unreadable_target.exists() and unreadable_target.chmod(0o600))

        cases = [
            ("missing", missing_target),
            ("directory", dir_target),
            ("symlink", symlink_json),
        ]
        if os.geteuid() != 0:
            cases.append(("unreadable", unreadable_target))

        for label, bad_path in cases:
            with self.subTest(case=label):
                dest = self.out_dir / f"fail-{label}.deb"
                # Even with a valid 4th-arg SHA-256, an invalid AF_RELEASE_JSON_FILE must fail closed.
                res = self._run_bash(
                    self._curl_stub_snippet()
                    + r'''
AF_RELEASE_JSON_FILE="$BAD_META_FILE" download_file "$TARGET_URL" "$DEST_FILE" "emby" "$VALID_SHA"
''',
                    env_overrides={
                        "BAD_META_FILE": str(bad_path),
                        "FIXTURE_FILE": str(self.fixture_file),
                        "TARGET_URL": SAMPLE_URL,
                        "DEST_FILE": str(dest),
                        "VALID_SHA": self.fixture_sha256,
                    },
                )
                self.assertNotEqual(res.returncode, 0, f"AF_RELEASE_JSON_FILE={label} must fail closed")
                self.assertIn("Release metadata file is unavailable", res.stderr)

    def test_download_servarr_archive_with_large_tag_json(self):
        version = "7.0.3.10918"
        asset_name = f"Radarr.master.{version}.linux-core-x64.tar.gz"
        asset_url = f"https://github.com/Radarr/Radarr/releases/download/v{version}/{asset_name}"

        good_tag_json = self.root / "radarr-tag-good.json"
        good_tag_json.write_text(
            _build_large_release_json(asset_url, asset_name, self.fixture_sha256),
            encoding="utf-8",
        )
        bad_tag_json = self.root / "radarr-tag-bad.json"
        bad_tag_json.write_text(
            _build_large_release_json(asset_url, asset_name, self.wrong_sha256),
            encoding="utf-8",
        )
        unresolved_tag_json = self.root / "radarr-tag-unresolved.json"
        unresolved_tag_json.write_text(
            _build_large_release_json(
                f"https://github.com/Radarr/Radarr/releases/download/v{version}/Radarr.master.{version}.linux-core-arm64.tar.gz",
                f"Radarr.master.{version}.linux-core-arm64.tar.gz",
                self.wrong_sha256,
            ),
            encoding="utf-8",
        )

        # 1. Valid >128 KiB tag JSON resolves asset, downloads, and verifies digest via temp file.
        dest_ok = self.out_dir / "radarr-ok.tar.gz"
        log_ok = self.log_dir / "servarr-ok.log"
        res_ok = self._run_bash(
            self._curl_stub_snippet()
            + r'''
af_github_curl() {
    cat -- "$TAG_JSON_FIXTURE"
}
af_logged download_servarr_archive "Radarr/Radarr" "7.0.3.10918" "x64" "$DEST_FILE"
''',
            env_overrides={
                "LOGFILE": str(log_ok),
                "TAG_JSON_FIXTURE": str(good_tag_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": asset_url,
                "DEST_FILE": str(dest_ok),
            },
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(dest_ok.read_bytes(), self.fixture_bytes)
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

        # 2. Wrong digest in >128 KiB tag JSON fails closed.
        dest_bad = self.out_dir / "radarr-bad.tar.gz"
        res_bad = self._run_bash(
            self._curl_stub_snippet()
            + r'''
af_github_curl() {
    cat -- "$TAG_JSON_FIXTURE"
}
af_logged download_servarr_archive "Radarr/Radarr" "7.0.3.10918" "x64" "$DEST_FILE"
''',
            env_overrides={
                "LOGFILE": str(self.log_dir / "servarr-bad.log"),
                "TAG_JSON_FIXTURE": str(bad_tag_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": asset_url,
                "DEST_FILE": str(dest_bad),
            },
        )
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

        # 3. Unresolved asset clears release metadata (AF_RELEASE_JSON_FILE is empty during download_file).
        dest_unres = self.out_dir / "radarr-unresolved.tar.gz"
        meta_path = self.root / "servarr-unres-meta-path"
        meta_mode = self.root / "servarr-unres-meta-mode"
        meta_env = self.root / "servarr-unres-meta-env"
        sidecar = self.out_dir / "radarr-unresolved.tar.gz.sha256"
        sidecar.write_text(f"{self.fixture_sha256}  {asset_name}\n", encoding="utf-8")
        res_unres = self._run_bash(
            self._curl_stub_snippet(record_meta=True)
            + r'''
af_github_curl() {
    cat -- "$TAG_JSON_FIXTURE"
}
download_servarr_archive "Radarr/Radarr" "7.0.3.10918" "x64" "$DEST_FILE"
''',
            env_overrides={
                "TAG_JSON_FIXTURE": str(unresolved_tag_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": asset_url,
                "DEST_FILE": str(dest_unres),
                "META_PATH_RECORD": str(meta_path),
                "META_MODE_RECORD": str(meta_mode),
                "META_ENV_RECORD": str(meta_env),
            },
        )
        self.assertEqual(res_unres.returncode, 0, res_unres.stdout + res_unres.stderr)
        self.assertEqual(meta_path.read_text(encoding="utf-8").strip(), "")
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

    def test_empty_release_json_ignores_stale_global_release_json(self):
        stale_bad_json = json.dumps(
            {
                "tag_name": "4.10.3.0",
                "assets": [
                    {
                        "name": SAMPLE_ASSET,
                        "browser_download_url": SAMPLE_URL,
                        "digest": f"sha256:{self.wrong_sha256}",
                    }
                ],
            }
        )
        good_fallback_json = json.dumps(
            {
                "tag_name": "4.10.3.0",
                "assets": [
                    {
                        "name": SAMPLE_ASSET,
                        "browser_download_url": SAMPLE_URL,
                        "digest": f"sha256:{self.fixture_sha256}",
                    }
                ],
            }
        )
        stale_file = self.root / "stale-bad.json"
        stale_file.write_text(stale_bad_json, encoding="utf-8")
        fallback_file = self.root / "fallback-good.json"
        fallback_file.write_text(good_fallback_json, encoding="utf-8")

        # readonly: the helper cannot unset it, so download_file must still ignore it.
        for export_stale, export_stmt in enumerate(("", "export RELEASE_JSON\n", "readonly RELEASE_JSON\n")):
            with self.subTest(stale=export_stmt.strip() or "plain"):
                dest = self.out_dir / f"stale-ignored-{int(export_stale)}.deb"
                res = self._run_bash(
                    self._curl_stub_snippet()
                    + r'''
af_github_curl() {
    cat -- "$FALLBACK_JSON_FIXTURE"
}
RELEASE_JSON="$(<"$STALE_JSON_FIXTURE")"
'''
                    + export_stmt
                    + r'''
AF_RELEASE_JSON_FILE="/nonexistent/stale-path.json"
af_logged download_file_with_release_json "" "$TARGET_URL" "$DEST_FILE" "emby"
# Caller's global variables must remain intact afterwards.
[[ "$RELEASE_JSON" == "$(<"$STALE_JSON_FIXTURE")" ]] || { echo "STALE_GLOBAL_MUTATED" >&2; exit 1; }
[[ "$AF_RELEASE_JSON_FILE" == "/nonexistent/stale-path.json" ]] || { echo "STALE_FILE_VAR_MUTATED" >&2; exit 1; }
''',
                    env_overrides={
                        "LOGFILE": str(self.log_dir / f"stale-{int(export_stale)}.log"),
                        "STALE_JSON_FIXTURE": str(stale_file),
                        "FALLBACK_JSON_FIXTURE": str(fallback_file),
                        "FIXTURE_FILE": str(self.fixture_file),
                        "TARGET_URL": SAMPLE_URL,
                        "DEST_FILE": str(dest),
                    },
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(dest.read_bytes(), self.fixture_bytes)

    def test_installer_owned_release_json_file_global_is_not_the_handoff(self):
        # Installers may keep their own RELEASE_JSON_FILE global (a fetched release.json that is
        # deleted early, or a releases *list*). download_file must only read the namespaced
        # AF_RELEASE_JSON_FILE handoff, so neither shape may break a verified download.
        list_file = self.root / "releases-list.json"
        list_file.write_text(json.dumps([{"tag_name": "4.10.3.0", "assets": []}]), encoding="utf-8")
        for label, installer_value in (("deleted", str(self.root / "deleted-release.json")),
                                       ("list", str(list_file))):
            for export_var in (False, True):
                with self.subTest(file=label, exported=export_var):
                    dest = self.out_dir / f"installer-global-{label}-{int(export_var)}.deb"
                    res = self._run_bash(
                        self._curl_stub_snippet()
                        + 'RELEASE_JSON_FILE="$INSTALLER_RELEASE_JSON_FILE"\n'
                        + ("export RELEASE_JSON_FILE\n" if export_var else "")
                        + 'af_logged download_file "$TARGET_URL" "$DEST_FILE" "emby" "$VALID_SHA"\n'
                        + 'af_logged download_file_with_release_json "" "$TARGET_URL" "$DEST_FILE.2" "emby" "$VALID_SHA"\n',
                        env_overrides={
                            "LOGFILE": str(self.log_dir / f"installer-global-{label}-{int(export_var)}.log"),
                            "INSTALLER_RELEASE_JSON_FILE": installer_value,
                            "FIXTURE_FILE": str(self.fixture_file),
                            "TARGET_URL": SAMPLE_URL,
                            "DEST_FILE": str(dest),
                            "VALID_SHA": self.fixture_sha256,
                        },
                    )
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    self.assertEqual(dest.read_bytes(), self.fixture_bytes)

    def test_exported_oversized_legacy_release_json_never_reaches_children(self):
        # A caller that exported an oversized RELEASE_JSON must not break the helper: every
        # layer is dropped inside its subshell, so mktemp/curl/sha256sum never inherit it.
        good_json = self.root / "exported-good.json"
        good_json.write_text(_build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256), encoding="utf-8")
        meta_env = self.root / "exported-meta-env"
        cases = [
            (release_arg, sha_arg, shadow)
            for release_arg, sha_arg in (('"$GOOD_JSON"', '""'), ('""', '"$VALID_SHA"'))
            # shadow: call from a function whose value-less `local RELEASE_JSON` hides the
            # exported global from [[ -v ]] while bash still exports the global to children.
            for shadow in (False, True)
        ]
        for index, (release_arg, sha_arg, shadow) in enumerate(cases):
            with self.subTest(release_arg=release_arg, shadow=shadow):
                dest = self.out_dir / f"exported-{index}.deb"
                call = f'download_file_with_release_json {release_arg} "$TARGET_URL" "$DEST_FILE" "emby" {sha_arg}'
                if shadow:
                    call = f'shadowed() {{ local RELEASE_JSON; {call}; }}\nshadowed'
                res = self._run_bash(
                    self._curl_stub_snippet(record_meta=True)
                    + 'export RELEASE_JSON="$(head -c 140000 /dev/zero | tr "\\0" x)"\n'
                    + 'GOOD_JSON="$(<"$JSON_FIXTURE")"\n'
                    + call + '\n'
                    + '[[ ${#RELEASE_JSON} -eq 140000 ]] || { echo "CALLER_GLOBAL_CHANGED" >&2; exit 9; }\n',
                    env_overrides={
                        "JSON_FIXTURE": str(good_json),
                        "FIXTURE_FILE": str(self.fixture_file),
                        "TARGET_URL": SAMPLE_URL,
                        "DEST_FILE": str(dest),
                        "VALID_SHA": self.fixture_sha256,
                        "META_PATH_RECORD": str(self.root / "exported-meta-path"),
                        "META_MODE_RECORD": str(self.root / "exported-meta-mode"),
                        "META_ENV_RECORD": str(meta_env),
                    },
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertNotIn("Argument list too long", res.stderr)
                self.assertEqual(meta_env.read_text(encoding="utf-8").strip(), "ABSENT")
                self.assertEqual(dest.read_bytes(), self.fixture_bytes)

    def test_sigterm_during_download_removes_temp_file(self):
        good_json = self.root / "sigterm-good.json"
        good_json.write_text(_build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256), encoding="utf-8")
        started = self.root / "sigterm-started"
        script = (
            "set -euo pipefail\n"
            f'source "{LOGGING_LIB}"\nsource "{STATE_DOWNLOADS_LIB}"\n'
            "trap 'exit 143' TERM\n"
            'curl() { : > "$STARTED_MARKER"; sleep 30; }\n'
            'BIG_JSON="$(<"$JSON_FIXTURE")"\n'
            'download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_FILE" "emby"\n'
        )
        env = self._hermetic_env(
            JSON_FIXTURE=str(good_json), TARGET_URL=SAMPLE_URL, STARTED_MARKER=str(started),
            DEST_FILE=str(self.out_dir / "sigterm.deb"), LOGFILE="/dev/null",
        )
        proc = subprocess.Popen(["bash", "-c", script], env=env, start_new_session=True,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 20
            while not started.exists() and time.monotonic() < deadline and proc.poll() is None:
                time.sleep(0.05)
            self.assertTrue(started.exists(), "download never started")
            self.assertEqual(len(list(self.scratch_root.glob("af-release-json.*"))), 1)
            os.killpg(proc.pid, signal.SIGTERM)
            proc.communicate(timeout=20)
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.communicate()
        self.assertEqual(proc.returncode, 143)
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

    def test_sigint_is_reraised_so_untrapped_caller_stops(self):
        # Exiting 130 from an INT trap makes bash treat the interrupt as handled, so an
        # untrapped `if ! download_file_with_release_json ...` caller would carry on.
        good_json = self.root / "sigint-good.json"
        good_json.write_text(_build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256), encoding="utf-8")
        started = self.root / "sigint-started"
        script = (
            f'source "{LOGGING_LIB}"\nsource "{STATE_DOWNLOADS_LIB}"\n'
            'curl() { : > "$STARTED_MARKER"; sleep 30; }\n'
            'BIG_JSON="$(<"$JSON_FIXTURE")"\n'
            'if ! download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_FILE" "emby"; then\n'
            '    echo CALLER_CONTINUED\n'
            'fi\n'
            'echo CALLER_CONTINUED\n'
        )
        env = self._hermetic_env(
            JSON_FIXTURE=str(good_json), TARGET_URL=SAMPLE_URL, STARTED_MARKER=str(started),
            DEST_FILE=str(self.out_dir / "sigint.deb"), LOGFILE="/dev/null",
        )
        proc = subprocess.Popen(["bash", "-c", script], env=env, start_new_session=True,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            deadline = time.monotonic() + 20
            while not started.exists() and time.monotonic() < deadline and proc.poll() is None:
                time.sleep(0.05)
            self.assertTrue(started.exists(), "download never started")
            os.killpg(proc.pid, signal.SIGINT)
            out, _ = proc.communicate(timeout=20)
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.communicate()
        self.assertEqual(proc.returncode, -signal.SIGINT)
        self.assertNotIn("CALLER_CONTINUED", out)
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])

    def test_empty_or_whitespace_release_json_file_fails_closed(self):
        for label, content in (("empty", ""), ("newlines", "\n\n"), ("blank", " \t\n")):
            with self.subTest(content=label):
                meta = self.root / f"meta-{label}.json"
                meta.write_text(content, encoding="utf-8")
                res = self._run_bash(
                    self._curl_stub_snippet()
                    + 'AF_RELEASE_JSON_FILE="$META_FILE" download_file "$TARGET_URL" "$DEST_FILE" "emby" "$VALID_SHA"\n',
                    env_overrides={
                        "META_FILE": str(meta),
                        "FIXTURE_FILE": str(self.fixture_file),
                        "TARGET_URL": SAMPLE_URL,
                        "DEST_FILE": str(self.out_dir / f"meta-{label}.deb"),
                        "VALID_SHA": self.fixture_sha256,
                    },
                )
                self.assertNotEqual(res.returncode, 0, f"{label} metadata file must fail closed")

    def test_symlinked_scratch_root_is_refused_and_noclobber_is_tolerated(self):
        good_json = self.root / "scratch-guard.json"
        good_json.write_text(_build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256), encoding="utf-8")
        target = self.root / "symlink-target"
        target.mkdir()
        link = self.root / "scratch-link"
        link.symlink_to(target)
        common = {
            "JSON_FIXTURE": str(good_json),
            "FIXTURE_FILE": str(self.fixture_file),
            "TARGET_URL": SAMPLE_URL,
        }
        # A trailing slash makes [[ -L ]] follow the link, so test it explicitly.
        for variable in ("AF_JOB_SCRATCH_ROOT", "AF_JOB_SCRATCH_DIR", "TMPDIR"):
            for suffix in ("", "/", "//"):
                with self.subTest(symlinked=variable, suffix=suffix):
                    res = self._run_bash(
                        self._curl_stub_snippet()
                        + 'unset AF_JOB_SCRATCH_ROOT AF_JOB_SCRATCH_DIR\n'
                        + 'export "$SCRATCH_VAR=$SCRATCH_VALUE"\n'
                        + 'download_file_with_release_json "$(<"$JSON_FIXTURE")" "$TARGET_URL" "$DEST_FILE" "emby"\n',
                        env_overrides={
                            **common,
                            "SCRATCH_VAR": variable,
                            "SCRATCH_VALUE": str(link) + suffix,
                            "DEST_FILE": str(self.out_dir / f"{variable}{len(suffix)}.deb"),
                        },
                    )
                    self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                    self.assertEqual(list(target.iterdir()), [])
        res = self._run_bash(
            self._curl_stub_snippet()
            + 'set -C\n'
            + 'download_file_with_release_json "$(<"$JSON_FIXTURE")" "$TARGET_URL" "$DEST_FILE" "emby"\n',
            env_overrides={**common, "DEST_FILE": str(self.out_dir / "noclobber.deb")},
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    def test_scratch_dir_precedence_and_auto_creation(self):
        good_json = self.root / "scratch-good.json"
        good_json.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256),
            encoding="utf-8",
        )
        meta_path = self.root / "scratch-meta-path"
        meta_mode = self.root / "scratch-meta-mode"
        meta_env = self.root / "scratch-meta-env"

        # 1. Non-existent AF_JOB_SCRATCH_ROOT is created automatically (mode 0700) and cleaned up.
        uncreated_root = self.root / "new-scratch-root"
        res1 = self._run_bash(
            self._curl_stub_snippet(record_meta=True)
            + r'''
BIG_JSON="$(<"$JSON_FIXTURE")"
download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_FILE" "emby"
''',
            env_overrides={
                "AF_JOB_SCRATCH_ROOT": str(uncreated_root),
                "JSON_FIXTURE": str(good_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_FILE": str(self.out_dir / "scratch-1.deb"),
                "META_PATH_RECORD": str(meta_path),
                "META_MODE_RECORD": str(meta_mode),
                "META_ENV_RECORD": str(meta_env),
            },
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(Path(meta_path.read_text(encoding="utf-8").strip()).parent, uncreated_root)
        self.assertEqual(uncreated_root.stat().st_mode & 0o777, 0o700)
        self.assertEqual(list(uncreated_root.glob("af-release-json.*")), [])

        # 2. Existing AF_JOB_SCRATCH_DIR takes precedence over AF_JOB_SCRATCH_ROOT.
        job_dir = self.root / "job-scratch-dir"
        job_dir.mkdir(mode=0o700)
        res2 = self._run_bash(
            self._curl_stub_snippet(record_meta=True)
            + r'''
BIG_JSON="$(<"$JSON_FIXTURE")"
download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_FILE" "emby"
''',
            env_overrides={
                "AF_JOB_SCRATCH_DIR": str(job_dir),
                "AF_JOB_SCRATCH_ROOT": str(self.scratch_root),
                "JSON_FIXTURE": str(good_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_FILE": str(self.out_dir / "scratch-2.deb"),
                "META_PATH_RECORD": str(meta_path),
                "META_MODE_RECORD": str(meta_mode),
                "META_ENV_RECORD": str(meta_env),
            },
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(Path(meta_path.read_text(encoding="utf-8").strip()).parent, job_dir)
        self.assertEqual(list(job_dir.glob("af-release-json.*")), [])

        # 3. With neither AF_JOB_SCRATCH_DIR nor AF_JOB_SCRATCH_ROOT set, falls back to TMPDIR.
        res3 = self._run_bash(
            self._curl_stub_snippet(record_meta=True)
            + r'''
BIG_JSON="$(<"$JSON_FIXTURE")"
download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_FILE" "emby"
''',
            env_overrides={
                "AF_JOB_SCRATCH_ROOT": None,
                "JSON_FIXTURE": str(good_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_FILE": str(self.out_dir / "scratch-3.deb"),
                "META_PATH_RECORD": str(meta_path),
                "META_MODE_RECORD": str(meta_mode),
                "META_ENV_RECORD": str(meta_env),
            },
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(Path(meta_path.read_text(encoding="utf-8").strip()).parent, self.tmp_dir)
        self.assertEqual(list(self.tmp_dir.glob("af-release-json.*")), [])

    def test_five_argument_contract_forwards_app_id_and_sha256(self):
        good_json = self.root / "five-arg-good.json"
        good_json.write_text(
            _build_large_release_json(SAMPLE_URL, SAMPLE_ASSET, self.fixture_sha256),
            encoding="utf-8",
        )
        dest_ok = self.out_dir / "five-arg-ok.deb"
        dest_bad = self.out_dir / "five-arg-bad.deb"
        dest_empty = self.out_dir / "five-arg-empty.deb"

        res = self._run_bash(
            self._curl_stub_snippet()
            + r'''
BIG_JSON="$(<"$JSON_FIXTURE")"

# 1. All 5 args with matching digest and matching large release JSON succeed via af_logged.
af_logged download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_OK" "emby" "$VALID_SHA"

# 2. Mismatched 5th arg sha256 fails closed even when the release JSON digest matches.
if af_logged download_file_with_release_json "$BIG_JSON" "$TARGET_URL" "$DEST_BAD" "emby" "$WRONG_SHA"; then
    echo "EXPECTED_5TH_ARG_MISMATCH_TO_FAIL" >&2
    exit 1
fi

# 3. Empty release JSON with 5th arg sha256 succeeds and ignores stale global RELEASE_JSON.
RELEASE_JSON='{"assets":[{"name":"emby-server-deb_4.10.3.0_amd64.deb","digest":"sha256:'"$WRONG_SHA"'"}]}'
af_logged download_file_with_release_json "" "$TARGET_URL" "$DEST_EMPTY" "emby" "$VALID_SHA"
''',
            env_overrides={
                "LOGFILE": str(self.log_dir / "five-arg.log"),
                "JSON_FIXTURE": str(good_json),
                "FIXTURE_FILE": str(self.fixture_file),
                "TARGET_URL": SAMPLE_URL,
                "DEST_OK": str(dest_ok),
                "DEST_BAD": str(dest_bad),
                "DEST_EMPTY": str(dest_empty),
                "VALID_SHA": self.fixture_sha256,
                "WRONG_SHA": self.wrong_sha256,
            },
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(dest_ok.read_bytes(), self.fixture_bytes)
        self.assertEqual(dest_empty.read_bytes(), self.fixture_bytes)
        self.assertEqual(list(self.scratch_root.glob("af-release-json.*")), [])


if __name__ == "__main__":
    unittest.main()
