import fcntl
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import COMMON_LIB_MODULES, common_functions, replace_paths_once


ROOT = Path(__file__).resolve().parents[1]


class MarketplaceSystemToolsTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def file(self, relative, text):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def run_bash(self, script, **environment):
        result = subprocess.run(["bash", "-euo", "pipefail", "-c", script], capture_output=True, text=True,
                                env={**os.environ, "TEST_ROOT": str(self.root), **environment}, timeout=15)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.splitlines()

    def test_setdisk_uses_decimal_quantities_and_rejects_overflow(self):
        setquota = self.file("bin/setquota", '#!/bin/sh\nprintf "%s\\n" "$@" > "$QUOTA_CALL"\n')
        setquota.chmod(0o755)
        call_path = self.root / "quota-call"
        environment = {
            **os.environ,
            "PATH": f"{setquota.parent}:/usr/bin:/bin",
            "QUOTA_CALL": str(call_path),
        }
        for size, expected in (("08GB", 8 << 30), ("0009mb", 9 << 20), ("000TB", 0),
                               ("8796093022208MB", None), ("999999999999999999999999TB", None)):
            with self.subTest(size=size):
                call_path.unlink(missing_ok=True)
                result = subprocess.run(
                    ["bash", str(ROOT / "packages/system/setdisk"), "--username", "testuser", "--size", size, "--json"],
                    env=environment, capture_output=True, text=True, timeout=5,
                )
                response = json.loads(result.stdout)
                if expected is None:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual(response["status"], "failed")
                    self.assertFalse(call_path.exists())
                else:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(response["quota_bytes"], expected)
                    blocks = str(expected // 1024)
                    self.assertEqual(call_path.read_text().splitlines(), ["-u", "testuser", blocks, blocks, "0", "0", "-a"])


    def cli_script(self):
        source = replace_paths_once(
            (ROOT / "packages/system/af").read_text(),
            [(prefix, str(self.root) + prefix) for prefix in ("/opt/", "/usr/local/", "/install/")],
        )
        return self.file("af", source)

    def test_cli_executes_authoritative_binary_before_loading_legacy_helpers(self):
        script = self.cli_script()
        for relative in (
            "custom/af-cli",
            "opt/AetherFlow/current/bin/af",
            "opt/AetherFlow/current/af",
            "usr/local/bin/af-cli",
            "opt/AetherFlow/bin/af-cli",
        ):
            with self.subTest(binary=relative):
                binary = self.file(relative, '#!/bin/bash\nprintf "%s\\n" "$@"\nexit 23\n')
                binary.chmod(0o755)
                environment = {**os.environ, "AETHERFLOW_USE_RUNNER": "1"}
                if relative.startswith("custom/"):
                    environment["AETHERFLOW_CLI_BIN"] = str(binary)
                result = subprocess.run(["bash", str(script), "install", "rclone", "--port", "23456"],
                                        env=environment, text=True, capture_output=True, timeout=10)
                self.assertEqual(result.returncode, 23, result.stderr)
                self.assertEqual(result.stdout.splitlines(), ["install", "rclone", "--port", "23456"])
                binary.unlink()

    def test_cli_runner_required_without_binary_fails_closed(self):
        result = subprocess.run(["bash", str(self.cli_script()), "remove", "rclone"],
                                env={**os.environ, "AETHERFLOW_USE_RUNNER": "1", "AETHERFLOW_CLI_BIN": ""},
                                text=True, capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("authoritative af-cli is required", result.stderr)

    def test_cli_bash_fallback_honors_shared_maintenance_lock(self):
        script = self.cli_script()
        self.file("opt/AetherFlow/packages/common.sh", common_functions("safe_config_python", "validate_config_paths"))
        self.file("opt/AetherFlow/packages/package/install/installpackage-fixture", '#!/bin/sh\necho fixture-install\n')
        lock = self.file("opt/AetherFlow/logs/maintenance.lock", "")
        environment = {**os.environ, "TERM": "xterm", "AETHERFLOW_USE_RUNNER": "0", "AETHERFLOW_CLI_BIN": ""}
        with lock.open("a") as descriptor:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            result = subprocess.run(["bash", str(script), "install", "fixture"], env=environment,
                                    text=True, capture_output=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("maintenance operation is running", result.stderr)
            self.assertNotIn("fixture-install", result.stdout)
        result = subprocess.run(["bash", str(script), "install", "fixture"], env=environment,
                                text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("fixture-install", result.stdout)


    def test_common_sh_modular_loader_is_idempotent_and_bounded(self):
        common_lines = (ROOT / "packages/common.sh").read_text(encoding="utf-8").splitlines()
        self.assertLessEqual(len(common_lines), 100)
        for mod in COMMON_LIB_MODULES:
            mod_path = ROOT / "packages/lib" / mod
            self.assertTrue(mod_path.is_file(), f"missing common.sh module {mod}")
            # Cap raised from 1800 to 2200 after Wave 1B hardening grew apache_dns_locks.sh
            # (1944 lines) and systemd_credentials.sh (1966 lines) with dirfd/atomic guards.
            self.assertLess(len(mod_path.read_text(encoding="utf-8").splitlines()), 2200, mod)

        probe = f"""
export LOGFILE="{self.root / 'loader.log'}"
export LOCK_DIR="{self.root / 'install'}"
export AETHERFLOW_SKIP_ENV_FILES=1
source "{ROOT / 'packages/common.sh'}"
AF_PENDING_VERSION_PATHS+=("/tmp/sentinel")
source "{ROOT / 'packages/common.sh'}"
printf 'count=%s\\n' "${{#AF_PENDING_VERSION_PATHS[@]}}"
declare -F af_logged prepare_apt_package_transaction begin_state_transaction safe_config_python configure_apache_app_listener af_write_failure_receipt af_syncthing_listener_owned_by_unit wait_for_service_ready >/dev/null
printf 'ok\\n'
"""
        lines = self.run_bash(probe)
        self.assertEqual(lines, ["count=1", "ok"])


if __name__ == "__main__":
    unittest.main()
