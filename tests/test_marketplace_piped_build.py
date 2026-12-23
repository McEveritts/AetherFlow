import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions


def _build_minimal_bin_dir(target_dir: Path, names: tuple[str, ...]) -> Path:
    """Create a minimal PATH directory containing only the requested host utilities."""
    target_dir.mkdir(parents=True, exist_ok=True)
    for name in names:
        resolved = shutil.which(name)
        if resolved:
            (target_dir / name).symlink_to(resolved)
    return target_dir


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class PipedBuildProxyHardeningTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="af-safe-rm-refusals-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        helpers = common_functions("safe_rm_rf", "validate_config_paths", "safe_config_python")
        preamble = (
            "set -euo pipefail\n"
            "log_info() { :; }\n"
            "log_warn() { :; }\n"
            "log_error() { printf '%s\\n' \"$*\" >&2; }\n"
            "print_error() { printf '%s\\n' \"$*\" >&2; }\n"
            "print_warn() { printf '%s\\n' \"$*\" >&2; }\n"
        )
        self.common = self.root / "common.sh"
        self.common.write_text(preamble + helpers, encoding="utf-8")

    def test_safe_rm_rf_refusals_remain_intact(self):
        target = self.root / "var/lib/piped/keep-me"
        target.mkdir(parents=True)
        (target / "sentinel").write_text("alive", encoding="utf-8")

        sym_parent = self.root / "var/lib/piped-link"
        sym_parent.symlink_to(self.root / "var/lib/piped")

        # Minimal PATH containing real utilities used by safe_rm_rf, intentionally omitting mountpoint.
        no_mountpoint_bin = _build_minimal_bin_dir(
            self.root / "no-mountpoint-rm",
            ("bash", "cat", "python3", "rm", "realpath", "readlink", "dirname", "basename", "stat", "id", "find"),
        )

        # 1. Shared root refusal
        r1 = subprocess.run(
            ["bash", "-c", f'source "{self.common}"; safe_rm_rf /var/lib'],
            text=True,
            capture_output=True,
            env=dict(os.environ),
        )
        self.assertNotEqual(r1.returncode, 0)

        # 2. Traversal refusal
        r2 = subprocess.run(
            ["bash", "-c", f'source "{self.common}"; safe_rm_rf "{target}/../keep-me"'],
            text=True,
            capture_output=True,
            env=dict(os.environ),
        )
        self.assertNotEqual(r2.returncode, 0)

        # 3. Symlinked parent directory refusal via validate_config_paths
        r3 = subprocess.run(
            ["bash", "-c", f'source "{self.common}"; safe_rm_rf "{sym_parent}/keep-me"'],
            text=True,
            capture_output=True,
            env=dict(os.environ),
        )
        self.assertNotEqual(r3.returncode, 0)

        # 4. Missing mountpoint refusal
        r4 = subprocess.run(
            ["bash", "-c", f'source "{self.common}"; safe_rm_rf "{target}"'],
            text=True,
            capture_output=True,
            env=dict(os.environ, PATH=str(no_mountpoint_bin)),
        )
        self.assertNotEqual(r4.returncode, 0)
        self.assertEqual(r4.stderr, "", f"Expected clean mountpoint refusal, got stderr: {r4.stderr!r}")
        self.assertTrue((target / "sentinel").exists(), "Target must remain untouched when safe_rm_rf refuses")


if __name__ == "__main__":
    unittest.main()
