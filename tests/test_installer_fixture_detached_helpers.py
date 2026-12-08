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


if __name__ == "__main__":
    unittest.main()
