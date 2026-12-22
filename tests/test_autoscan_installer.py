#!/usr/bin/env python3
"""Focused offline regressions for Cloudbox Autoscan readiness parsing and SHA-512 checksum verification."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions


class AutoscanInstallerRegressionTests(unittest.TestCase):
    def test_application_readiness_url_parses_autoscan_with_and_without_pyyaml(self):
        helpers = common_functions(
            "resolve_app_readiness_path",
            "application_readiness_url",
            "wait_for_service_ready",
        )
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            cfg = root / "etc/autoscan/config.yml"
            cfg.parent.mkdir(parents=True, exist_ok=True)
            rebased_helpers = helpers.replace("/etc/autoscan/config.yml", str(cfg))

            # Shadow PyYAML in a separate directory to exercise the stdlib fallback path too.
            no_yaml_dir = root / "no-yaml"
            no_yaml_dir.mkdir()
            (no_yaml_dir / "yaml.py").write_text("raise ImportError('no pyyaml')\n", encoding="utf-8")

            cases = [
                ("host:\n  - 127.0.0.1\nport: 4141\n", "3030", "http://127.0.0.1:4141/health"),
                ("host:\n  - 192.0.2.45\n  - 127.0.0.1:4242\nport: 3030\n", "3030", "http://127.0.0.1:4242/health"),
                ("host:\n  - 192.0.2.45:5959\nport: 3030\n", "3030", "http://192.0.2.45:5959/health"),
                ('host: ["0.0.0.0:4343"]\n', "3030", "http://127.0.0.1:4343/health"),
                ("host:\n  - '[::1]:4444'\n", "3030", "http://[::1]:4444/health"),
            ]
            for yaml_text, fallback_port, expected_url in cases:
                cfg.write_text(yaml_text, encoding="utf-8")
                for mode, extra_env in (("default", {}), ("stdlib-fallback", {"PYTHONPATH": str(no_yaml_dir)})):
                    with self.subTest(mode=mode, expected=expected_url):
                        res = subprocess.run(
                            [
                                "bash",
                                "-c",
                                f"{rebased_helpers}\napplication_readiness_url autoscan {fallback_port}",
                            ],
                            env={**os.environ, **extra_env},
                            capture_output=True,
                            text=True,
                            timeout=10,
                        )
                        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                        self.assertEqual(res.stdout.strip(), expected_url)

    def test_verify_download_sha256_supports_sha512_in_checksums_and_rejects_sha256_manifest_mismatch(self):
        helpers = common_functions("verify_sha256", "verify_download_sha256")
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            payload = root / "autoscan_v1.4.0_linux_amd64"
            payload.write_bytes(b"autoscan-binary-payload")
            sha512 = hashlib.sha512(payload.read_bytes()).hexdigest()

            # Valid local checksums.txt with SHA-512 succeeds
            manifest = root / "checksums.txt"
            manifest.write_text(f"{sha512}  autoscan_v1.4.0_linux_amd64\n", encoding="utf-8")
            script = (
                helpers
                + '\nprint_error() { printf "%s\\n" "$*" >&2; }; log_info() { :; }; af_logged_stderr() { "$@"; }; curl() { return 22; }\n'
                + 'verify_download_sha256 "$1" autoscan "https://github.com/Cloudbox/autoscan/releases/download/v1.4.0/autoscan_v1.4.0_linux_amd64"\n'
            )
            ok = subprocess.run(["bash", "-c", script, "_", str(payload)], capture_output=True, text=True, timeout=10)
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)

            # Corrupt SHA-512 fails closed
            manifest.write_text(f"{'f' * 128}  autoscan_v1.4.0_linux_amd64\n", encoding="utf-8")
            bad = subprocess.run(["bash", "-c", script, "_", str(payload)], capture_output=True, text=True, timeout=10)
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn("SHA-512 digest mismatch", bad.stderr)

            # SHA-256-only manifest (.sha256) still rejects 128-hex digest
            manifest.unlink()
            (root / "autoscan_v1.4.0_linux_amd64.sha256").write_text(f"{sha512}\n", encoding="utf-8")
            reject = subprocess.run(["bash", "-c", script, "_", str(payload)], capture_output=True, text=True, timeout=10)
            self.assertNotEqual(reject.returncode, 0)
            self.assertIn("SHA-256 verification failed", reject.stderr)


if __name__ == "__main__":
    unittest.main()
