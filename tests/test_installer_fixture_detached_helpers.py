"""Regression tests ensuring InstallerFixture disables detached helper processes."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions  # noqa: E402
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


class DetachedHelperFixtureTests(unittest.TestCase):
    def test_launch_detached_helper_honors_test_opt_out_and_preserves_production_default(self):
        helper_src = common_functions("launch_detached_helper")
        with tempfile.TemporaryDirectory(prefix="af-detached-helper-") as tmp:
            root = Path(tmp)
            marker_disabled = root / "disabled.marker"
            marker_enabled = root / "enabled.marker"
            probe = root / "probe-helper.sh"
            probe.write_text(
                "#!/bin/bash\n"
                "printf 'ran\\n' > \"$1\"\n",
                encoding="utf-8",
            )
            probe.chmod(0o755)

            base_env = {
                k: v for k, v in os.environ.items()
                if k != "AF_TEST_DISABLE_DETACHED_HELPERS"
            }

            # With opt-out set, launch_detached_helper must succeed as a no-op.
            disabled = subprocess.run(
                [
                    "bash",
                    "-euc",
                    helper_src + '\nlaunch_detached_helper "$1" "$2"\n',
                    "detached-probe",
                    str(probe),
                    str(marker_disabled),
                ],
                env={**base_env, "AF_TEST_DISABLE_DETACHED_HELPERS": "1"},
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(disabled.returncode, 0, disabled.stdout + disabled.stderr)
            time.sleep(0.25)
            self.assertFalse(
                marker_disabled.exists(),
                "launch_detached_helper must not spawn helpers when AF_TEST_DISABLE_DETACHED_HELPERS=1",
            )

            # Without opt-out (production default), launch_detached_helper must still launch.
            enabled = subprocess.run(
                [
                    "bash",
                    "-euc",
                    helper_src + '\nlaunch_detached_helper "$1" "$2"\n',
                    "detached-probe",
                    str(probe),
                    str(marker_enabled),
                ],
                env=base_env,
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(enabled.returncode, 0, enabled.stdout + enabled.stderr)
            deadline = time.monotonic() + 3.0
            while time.monotonic() < deadline and not marker_enabled.exists():
                time.sleep(0.05)
            self.assertTrue(
                marker_enabled.exists(),
                "launch_detached_helper must still launch helpers in production when opt-out is unset",
            )

    def test_installer_fixture_disables_detached_helpers_and_isolates_certbot_sync(self):
        with InstallerFixture("tautulli") as fixture:
            marker = fixture.root / "detached-certbot-ran"
            fake_sync = fixture.file(
                "usr/local/bin/af-certbot-sync",
                "#!/bin/bash\n"
                "sleep 0.1\n"
                f"printf 'leaked\\n' > \"{marker}\"\n"
                "python3 -I - /etc/aetherflow/aetherflow.env </dev/null >/dev/null 2>&1 || true\n",
            )
            fake_sync.chmod(0o755)

            # Direct common.sh sourcing must default the test opt-out and rebase AF_CERTBOT_SYNC_BIN.
            probe_env = {
                k: v for k, v in os.environ.items()
                if k not in ("AF_TEST_DISABLE_DETACHED_HELPERS", "AF_CERTBOT_SYNC_BIN")
            }
            direct = subprocess.run(
                [
                    "bash",
                    "-euc",
                    'source "$1"; printf "%s|%s\\n" "${AF_TEST_DISABLE_DETACHED_HELPERS:-}" "${AF_CERTBOT_SYNC_BIN:-}"; write_lock tautulli',
                    "fixture-common-probe",
                    str(fixture.root / "packages/common.sh"),
                ],
                env={
                    **probe_env,
                    "PATH": str(fixture.commands) + ":/usr/bin:/bin",
                    "AF_FIXTURE_ROOT": str(fixture.root),
                    "AF_FIXTURE_APP": "tautulli",
                    "AF_FIXTURE_VERSION": "2.1.0",
                },
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(direct.returncode, 0, direct.stdout + direct.stderr)
            self.assertEqual(
                direct.stdout.strip(),
                f"1|{fixture.root / 'usr/local/bin/af-certbot-sync'}",
            )
            self.assertTrue(fixture.lock.is_file())
            fixture.lock.unlink()

            # A real installer run must not launch either a fixture-local or host af-certbot-sync helper.
            installed = fixture.run("install")
            self.assertEqual(installed.returncode, 0, installed.stdout + installed.stderr)
            self.assertTrue(fixture.lock.is_file())

            cmds_path = fixture.root / "commands.jsonl"
            cmds_before = cmds_path.read_text(encoding="utf-8").splitlines() if cmds_path.exists() else []
            time.sleep(0.35)
            cmds_after = cmds_path.read_text(encoding="utf-8").splitlines() if cmds_path.exists() else []

            self.assertFalse(
                marker.exists(),
                "InstallerFixture.run() must suppress detached helper execution during write_lock()",
            )
            self.assertEqual(
                cmds_after,
                cmds_before,
                f"Detached helper continued appending to commands.jsonl after fixture.run(): {cmds_after[len(cmds_before):]}",
            )
            parsed = [json.loads(line) for line in cmds_after]
            self.assertNotIn(
                ["python3", "-I", "-", "/etc/aetherflow/aetherflow.env"],
                parsed,
                "Host af-certbot-sync must never run inside InstallerFixture",
            )


if __name__ == "__main__":
    unittest.main()
