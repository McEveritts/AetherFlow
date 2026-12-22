"""Tests for file-based GitHub release metadata transport in download_file."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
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


if __name__ == "__main__":
    unittest.main()
