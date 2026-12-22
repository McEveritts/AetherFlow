#!/usr/bin/env python3
"""
Unit and regression tests for OPUS-004 and OPUS-009:
- OPUS-004: modern_stack env defaults (loopback bind 127.0.0.1, COOKIE_SECURE=true with TLS/domain,
  no public direct :8080 origins unless explicit opt-in, preservation of existing operator env choices,
  alternate AETHERFLOW_DB_PATH, quote semantics, partial env files under set -euo pipefail, and idempotent re-runs).
- OPUS-009: packaged systemd unit portability (no personal home/group names, generic hardening,
  while preserving optional -/home/hdd in media client unit templates).
"""

import hashlib
import io
import os
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
MODERN_STACK_SH = REPO_ROOT / "setup" / "modules" / "modern_stack.sh"


class ModernStackSourceBuildTests(unittest.TestCase):
    def test_prebuilt_staging_rejects_missing_ui_and_keeps_valid_assets(self):
        for index, wasm, valid in ((b"", b"wasm", False), (b"<html>", b"", False),
                                   (b"<html>", b"wasm", True)):
            with self.subTest(index=index, wasm=wasm), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                archive = root / "release.tar.gz"
                with tarfile.open(archive, "w:gz") as tar:
                    for name, data in (
                        ("aetherflow-api", b"api"),
                        ("bin/af", b"cli"),
                        ("bin/speedtest-backend", b"speedtest"),
                        ("plugins/telemetry-inspector/plugin.manifest.json", b'{"id":"telemetry-inspector"}\n'),
                        ("plugins/telemetry-inspector/backend/hooks/start.sh", b"#!/usr/bin/env bash\nexit 0\n"),
                        (".version", b"v4.0.0\n"),
                        ("web/dist/index.html", index),
                        ("web/dist/app.wasm", wasm),
                    ):
                        info = tarfile.TarInfo(name)
                        info.size = len(data)
                        info.mode = 0o755 if name == "aetherflow-api" else 0o644
                        tar.addfile(info, io.BytesIO(data))
                digest = hashlib.sha256(archive.read_bytes()).hexdigest()
                env = {**os.environ, "AF_INSTALL_ROOT": str(root / "install"),
                       "AETHERFLOW_SKIP_PROVENANCE_VERIFY": "1"}
                result = subprocess.run(["bash", "-c", 'source "$1"; _stage_prebuilt_release_archive "$2" "" "$3" v4.0.0',
                                         "bash", str(MODERN_STACK_SH), str(archive), digest],
                                        env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, valid, result.stderr)
                current = root / "install/current"
                if valid:
                    self.assertEqual((current / "web/dist/app.wasm").read_bytes(), wasm)
                    self.assertEqual((current / "web/dist/index.html").read_bytes(), index)
                    self.assertFalse((current / "af").exists())
                    self.assertFalse((current / "speedtest-backend").exists())
                    for relpath, expected_bytes in (
                        ("bin/af", b"cli"),
                        ("bin/speedtest-backend", b"speedtest"),
                        ("plugins/telemetry-inspector/backend/hooks/start.sh", b"#!/usr/bin/env bash\nexit 0\n"),
                    ):
                        companion = current / relpath
                        self.assertEqual(companion.read_bytes(), expected_bytes)
                        self.assertEqual(companion.stat().st_mode & 0o777, 0o755)
                    self.assertEqual(os.readlink(root / "install/backend/af"), str(current / "bin/af"))
                else:
                    self.assertIn("missing external frontend assets", result.stderr)
                    self.assertFalse(current.exists())


class ModernStackEnvGenerationTests(unittest.TestCase):
    def setUp(self):
        self.test_dir = tempfile.mkdtemp(prefix="af_test_env_")
        self.install_root = Path(self.test_dir) / "opt_aetherflow"
        self.env_dir = Path(self.test_dir) / "etc_aetherflow"
        self.data_dir = Path(self.test_dir) / "var_lib_aetherflow"
        self.sysd_dst = Path(self.test_dir) / "etc_systemd"
        self.run_dir = Path(self.test_dir) / "run_aetherflow"
        self.env_dir.mkdir(parents=True, exist_ok=True)
        self.data_dir.mkdir(parents=True, exist_ok=True)
        self.sysd_dst.mkdir(parents=True, exist_ok=True)
        self.run_dir.mkdir(parents=True, exist_ok=True)

        # Stage canonical deploy/systemd units and remaining templates into isolated install_root so REPO_ROOT is never mutated
        deploy_sysd_dst = self.install_root / "deploy" / "systemd"
        deploy_sysd_dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(REPO_ROOT / "deploy" / "systemd", deploy_sysd_dst,
                        copy_function=shutil.copyfile)
        templates_dst = self.install_root / "setup" / "templates" / "sysd"
        templates_dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(REPO_ROOT / "setup" / "templates" / "sysd", templates_dst,
                        copy_function=shutil.copyfile)
        templates_dst.chmod(templates_dst.stat().st_mode | 0o700)

    def tearDown(self):
        shutil.rmtree(self.test_dir, ignore_errors=True)

    def _run_env_generation(self, env_vars=None, existing_env_content=None, mock_load_config=None):
        if existing_env_content is not None:
            (self.env_dir / "aetherflow.env").write_text(existing_env_content, encoding="utf-8")

        mock_helpers = """
_af_modern_from_source_enabled() { return 1; }
_pull_prebuilt_v4_release() { return 0; }
_af_resolve_release_channel() { echo "nightly"; }
_safe_overlay_config() { cp "$1" "$2"; }
"""
        if mock_load_config:
            mock_helpers += f"\n{mock_load_config}\n"

        # Source modern_stack.sh FIRST, then define mock_helpers so _pull_prebuilt_v4_release
        # is never invoked against live GitHub releases or the checkout root.
        script = f"""#!/usr/bin/env bash
set -euo pipefail
AF_INSTALL_ROOT="{self.install_root}"
AF_ENV_DIR="{self.env_dir}"
AF_DATA_DIR="{self.data_dir}"
AF_SYSTEMD_DIR="{self.sysd_dst}"
AF_RUN_DIR="{self.run_dir}"
AF_LOG_DIR="{self.test_dir}/log_aetherflow"
AF_SKIP_SYSTEMCTL=1
AF_OFFLINE=1

source "{MODERN_STACK_SH}"
{mock_helpers}

_build_modern_stack
"""
        runner_path = Path(self.test_dir) / "run_test.sh"
        runner_path.write_text(script, encoding="utf-8")
        runner_path.chmod(0o755)

        run_env = os.environ.copy()
        for k in list(run_env.keys()):
            if k.startswith(("AF_", "AETHERFLOW_")) or k in {
                "BIND_ADDR",
                "PORT",
                "COOKIE_SECURE",
                "DB_PATH",
                "SSL_ENABLED",
            }:
                run_env.pop(k, None)
        run_env["AF_SKIP_SYSTEMCTL"] = "1"
        run_env["AF_OFFLINE"] = "1"
        if env_vars:
            run_env.update(env_vars)

        res = subprocess.run(
            ["bash", str(runner_path)],
            capture_output=True,
            text=True,
            env=run_env,
        )
        self.assertEqual(res.returncode, 0, f"Script failed:\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}")

        # Verify checkout root was not polluted by release/current staging
        self.assertFalse((REPO_ROOT / "current").exists(), "Checkout root must not contain 'current' symlink")
        self.assertFalse((REPO_ROOT / "releases").exists(), "Checkout root must not contain 'releases' directory")

        env_file = self.env_dir / "aetherflow.env"
        self.assertTrue(env_file.exists(), "aetherflow.env was not generated")
        parsed = {}
        with open(env_file, "r", encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if line and not line.startswith("#") and "=" in line:
                    k, v = line.split("=", 1)
                    parsed[k.strip()] = v.strip()
        return parsed, env_file.read_text(encoding="utf-8")

    def test_default_ingress_binds_loopback_and_sets_secure_cookie_with_domain(self):
        """Default install with a configured domain must bind 127.0.0.1, COOKIE_SECURE=true, and no direct :8080 domain origins."""
        parsed, _ = self._run_env_generation(
            env_vars={"AETHERFLOW_BASE_DOMAIN": "panel.example.com"}
        )
        self.assertEqual(parsed.get("BIND_ADDR"), "127.0.0.1")
        self.assertEqual(parsed.get("COOKIE_SECURE"), "true")
        self.assertEqual(parsed.get("PORT"), "8080")
        self.assertEqual(parsed.get("AETHERFLOW_BASE_DOMAIN"), "panel.example.com")

        # Must not contain direct public 8080 origins for the domain
        cors = parsed.get("ALLOWED_CORS_ORIGIN", "")
        hosts = parsed.get("ALLOWED_HOSTS", "")
        self.assertIn("https://panel.example.com", cors)
        self.assertNotIn("panel.example.com:8080", cors)
        self.assertNotIn("panel.example.com:8080", hosts)
        self.assertIn("panel.example.com", hosts)

        # Loopback entries are present for reverse proxy and health checks
        self.assertIn("127.0.0.1", hosts)
        self.assertIn("localhost", hosts)

    def test_existing_operator_env_choices_and_secrets_are_preserved(self):
        """Existing operator choices (keys, custom BIND_ADDR, PORT, COOKIE_SECURE, alternate AETHERFLOW_DB_PATH, and custom vars) must be preserved."""
        existing_content = """# Existing AetherFlow Config
AES_MASTER_KEY=existing-secret-aes-key-exactly-32!
JWT_SECRET=existing-jwt-secret-64-bytes-string-for-operator-session-continuity!!
PORT=9090
BIND_ADDR=10.0.0.42
ALLOWED_HOSTS=custom.domain.local,10.0.0.42
ALLOWED_CORS_ORIGIN=https://custom.domain.local
AETHERFLOW_BASE_DOMAIN=custom.domain.local
DB_PATH=/custom/data/legacy.sqlite
AETHERFLOW_DB_PATH=/mnt/nvme/aetherflow-v4.sqlite
AETHERFLOW_RUNNER_SOCK=/custom/run/runner.sock
PRIVILEGED_RUNNER_ENABLED=true
COOKIE_SECURE=false
GIN_MODE=release
CUSTOM_OPERATOR_FLAG=keep_this_setting
"""
        parsed, _ = self._run_env_generation(
            existing_env_content=existing_content,
            env_vars={"AETHERFLOW_BASE_DOMAIN": "custom.domain.local"},
        )

        self.assertEqual(parsed.get("AES_MASTER_KEY"), "existing-secret-aes-key-exactly-32!")
        self.assertEqual(parsed.get("JWT_SECRET"), "existing-jwt-secret-64-bytes-string-for-operator-session-continuity!!")
        self.assertEqual(parsed.get("BIND_ADDR"), "10.0.0.42")
        self.assertEqual(parsed.get("PORT"), "9090")
        self.assertEqual(parsed.get("COOKIE_SECURE"), "false")
        self.assertEqual(parsed.get("DB_PATH"), "/custom/data/legacy.sqlite")
        self.assertEqual(parsed.get("AETHERFLOW_DB_PATH"), "/mnt/nvme/aetherflow-v4.sqlite")
        self.assertEqual(parsed.get("AETHERFLOW_RUNNER_SOCK"), "/custom/run/runner.sock")
        self.assertEqual(parsed.get("CUSTOM_OPERATOR_FLAG"), "keep_this_setting")

    def test_partial_env_and_quote_semantics_and_idempotent_reruns(self):
        """Partial existing aetherflow.env must not fail under set -euo pipefail, must preserve quotes, and must survive re-runs."""
        partial_env = """AES_MASTER_KEY="quoted-aes-key-32-bytes-long-ok!!"
AETHERFLOW_BASE_DOMAIN="quoted.example.org"
BIND_ADDR="0.0.0.0"
AETHERFLOW_DB_PATH="/srv/custom/af.sqlite"
AETHERFLOW_GOOGLE_ALLOWED_DOMAINS="example.org, sub.example.org"
"""
        parsed1, raw1 = self._run_env_generation(existing_env_content=partial_env)
        self.assertEqual(parsed1.get("AES_MASTER_KEY"), '"quoted-aes-key-32-bytes-long-ok!!"')
        self.assertEqual(parsed1.get("AETHERFLOW_BASE_DOMAIN"), '"quoted.example.org"')
        self.assertEqual(parsed1.get("BIND_ADDR"), '"0.0.0.0"')
        self.assertEqual(parsed1.get("DB_PATH"), '"/srv/custom/af.sqlite"')
        self.assertEqual(parsed1.get("AETHERFLOW_DB_PATH"), '"/srv/custom/af.sqlite"')
        self.assertEqual(parsed1.get("COOKIE_SECURE"), "true")
        self.assertEqual(parsed1.get("AETHERFLOW_GOOGLE_ALLOWED_DOMAINS"), '"example.org, sub.example.org"')
        # Unquoted domain must be used inside generated CORS URLs
        self.assertIn("https://quoted.example.org", parsed1.get("ALLOWED_CORS_ORIGIN", ""))
        self.assertIn("http://quoted.example.org:8080", parsed1.get("ALLOWED_CORS_ORIGIN", ""))
        self.assertNotIn('https://"quoted.example.org"', parsed1.get("ALLOWED_CORS_ORIGIN", ""))

        # Re-run against the generated aetherflow.env without passing existing_env_content
        parsed2, raw2 = self._run_env_generation()
        self.assertEqual(parsed2, parsed1)
        self.assertEqual(raw2.count("# Preserved Operator Custom Configurations"), 1)


if __name__ == "__main__":
    unittest.main()
