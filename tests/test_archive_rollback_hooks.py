"""Unit tests for archive rollback hook windows."""
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions


HELPERS = (
    "safe_config_python",
    "validate_config_paths",
    "safe_restore_path_from_backup",
    "safe_rm_rf",
    "af_archive_state_paths_nofollow_ok",
    "stage_app_archive",
    "rollback_app_archive_update",
)


class ArchiveRollbackHooksTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-archive-hooks-", dir="/var/tmp")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        os.chmod(self.root, 0o755)
        for sub in ("opt", "var/lib/demo", "etc/systemd/system", "tmp"):
            d = self.root / sub
            d.mkdir(parents=True, exist_ok=True)
            os.chmod(d, 0o755)

        self.dest = self.root / "opt/demo"
        self.dest.mkdir(mode=0o755)
        os.chmod(self.dest, 0o755)
        (self.dest / "demo-bin").write_text("#!/bin/sh\necho v1\n")
        os.chmod(self.dest / "demo-bin", 0o755)

        self.state = self.root / "var/lib/demo"
        (self.state / "data.txt").write_text("state-v1\n")

        self.archive_src = self.root / "tmp/src-v2"
        self.archive_src.mkdir(mode=0o755)
        os.chmod(self.archive_src, 0o755)
        bin_v2 = self.archive_src / "demo-bin"
        bin_v2.write_text("#!/bin/sh\necho v2\n")
        os.chmod(bin_v2, 0o755)
        self.archive = self._make_archive("release-v2.tar.gz")

    def _make_archive(self, filename):
        archive = self.root / "tmp" / filename
        with tarfile.open(archive, "w:gz") as tf:
            tf.add(self.archive_src / "demo-bin", arcname="demo-bin")
        return archive

    def _run_bash(self, body, extra_env=None):
        helper_src = common_functions(*HELPERS)
        # Rebase /etc/systemd/system inside extracted helpers so tests never touch host paths.
        rebased = helper_src.replace("/etc/systemd/system", f"{self.root}/etc/systemd/system")
        preamble = f"""set -euo pipefail
print_warn() {{ printf '[WARN] %s\\n' "$*" >&2; }}
print_error() {{ printf '[ERROR] %s\\n' "$*" >&2; }}
af_logged() {{ "$@"; }}
systemctl() {{
    printf 'systemctl %s\\n' "$*" >> "{self.root}/events.log"
    case "${{1:-}}" in
        is-active|is-enabled) return 3 ;;
        *) return 0 ;;
    esac
}}
stop_systemd_unit() {{
    printf 'stop %s\\n' "$1" >> "{self.root}/events.log"
    return 0
}}
quiesce_services_for_rollback() {{
    printf 'quiesce %s\\n' "$*" >> "{self.root}/events.log"
    return 0
}}
{rebased}
"""
        env = dict(os.environ, TEST_ROOT=str(self.root))
        if extra_env:
            env.update(extra_env)
        script_path = self.root / "tmp/hook_test_runner.sh"
        script_path.write_text(preamble + "\n" + body, encoding="utf-8")
        return subprocess.run(
            ["bash", str(script_path)],
            capture_output=True,
            text=True,
            timeout=20,
            env=env,
        )

    def test_signal_inside_stage_app_archive_runs_preregistered_hooks(self):
        for sig_name, expected_rc in (("TERM", 143), ("INT", 130)):
            with self.subTest(signal=sig_name):
                events = self.root / "events.log"
                events.unlink(missing_ok=True)
                archive = self._make_archive(f"release-{sig_name}.tar.gz")
                body = f"""
my_rollback_hook() {{
    printf 'hook_ran\\n' >> "{events}"
}}
my_safety_hook() {{
    printf 'safety_hook_ran:%s\\n' "${{1:-}}" >> "{events}"
}}
stop_systemd_unit() {{
    printf 'stop %s\\n' "$1" >> "{events}"
    kill -{sig_name} $$
}}
AF_ARCHIVE_ROLLBACK_HOOK="my_rollback_hook"
AF_ARCHIVE_ROLLBACK_SAFETY_HOOK="my_safety_hook"
stage_app_archive "{archive}" "{self.dest}" "demo-bin" "{self.state}" "demo" "."
"""
                res = self._run_bash(body)
                self.assertEqual(res.returncode, expected_rc, res.stderr)
                log_lines = events.read_text().splitlines()
                self.assertIn("hook_ran", log_lines, f"Pre-registered hook missed on SIG{sig_name}: {log_lines}")
                self.assertIn("safety_hook_ran:true", log_lines, f"Pre-registered safety hook missed on SIG{sig_name}: {log_lines}")

    def test_safety_hook_runs_and_existing_hook_skipped_on_failed_restore(self):
        events = self.root / "events.log"
        events.unlink(missing_ok=True)
        body = f"""
my_rollback_hook() {{
    printf 'regular_hook_ran\\n' >> "{events}"
}}
my_safety_hook() {{
    printf 'safety_hook_ran:%s\\n' "${{1:-}}" >> "{events}"
    AF_ARCHIVE_PREVIOUS=false
    af_logged systemctl disable demo
    af_logged systemctl mask demo
}}
stage_app_archive "{self.archive}" "{self.dest}" "demo-bin" "{self.state}" "demo" "."
AF_ARCHIVE_ROLLBACK_HOOK="my_rollback_hook"
AF_ARCHIVE_ROLLBACK_SAFETY_HOOK="my_safety_hook"
# Force restore failure during rollback.
safe_restore_path_from_backup() {{
    printf 'restore_failed:%s\\n' "$2" >> "{events}"
    return 1
}}
exit 42
"""
        res = self._run_bash(body)
        self.assertEqual(res.returncode, 42, res.stderr)
        log_lines = events.read_text().splitlines()
        self.assertNotIn("regular_hook_ran", log_lines, f"Existing hook must be skipped when restore fails: {log_lines}")
        self.assertIn("safety_hook_ran:false", log_lines, f"Safety hook must still run when restore fails: {log_lines}")
        self.assertIn("systemctl disable demo", log_lines)
        self.assertIn("systemctl mask demo", log_lines)
        self.assertFalse(any(line == "systemctl restart demo" for line in log_lines))
        self.assertIn("incomplete", res.stderr.lower())

    def test_safety_hook_runs_on_quiesce_failure(self):
        events = self.root / "events.log"
        events.unlink(missing_ok=True)
        body_quiesce = f"""
my_rollback_hook() {{ printf 'regular_hook_ran\\n' >> "{events}"; }}
my_safety_hook() {{ printf 'safety_hook_ran:%s\\n' "${{1:-}}" >> "{events}"; }}
stage_app_archive "{self.archive}" "{self.dest}" "demo-bin" "{self.state}" "demo" "."
AF_ARCHIVE_ROLLBACK_HOOK="my_rollback_hook"
AF_ARCHIVE_ROLLBACK_SAFETY_HOOK="my_safety_hook"
quiesce_services_for_rollback() {{ return 1; }}
exit 17
"""
        res1 = self._run_bash(body_quiesce)
        self.assertEqual(res1.returncode, 17, res1.stderr)
        lines1 = events.read_text().splitlines()
        self.assertNotIn("regular_hook_ran", lines1)
        self.assertIn("safety_hook_ran:false", lines1)

    def test_safety_hook_runs_on_regular_hook_failure(self):
        events = self.root / "events.log"
        events.unlink(missing_ok=True)
        body_hook_fail = f"""
my_rollback_hook() {{
    printf 'regular_hook_failed\\n' >> "{events}"
    return 1
}}
my_safety_hook() {{
    printf 'safety_hook_ran:%s\\n' "${{1:-}}" >> "{events}"
}}
stage_app_archive "{self.archive}" "{self.dest}" "demo-bin" "{self.state}" "demo" "."
AF_ARCHIVE_ROLLBACK_HOOK="my_rollback_hook"
AF_ARCHIVE_ROLLBACK_SAFETY_HOOK="my_safety_hook"
exit 19
"""
        res2 = self._run_bash(body_hook_fail)
        self.assertEqual(res2.returncode, 19, res2.stderr)
        lines2 = events.read_text().splitlines()
        self.assertIn("regular_hook_failed", lines2)
        self.assertIn("safety_hook_ran:false", lines2)
        self.assertFalse(any(line == "systemctl restart demo" for line in lines2))

    def test_default_unset_hook_semantics_and_successful_restore_ordering(self):
        events = self.root / "events.log"
        events.unlink(missing_ok=True)
        body = f"""
my_rollback_hook() {{
    printf 'regular_hook_ran\\n' >> "{events}"
}}
my_safety_hook() {{
    printf 'safety_hook_ran:%s\\n' "${{1:-}}" >> "{events}"
    AF_ARCHIVE_PREVIOUS=false
}}
stage_app_archive "{self.archive}" "{self.dest}" "demo-bin" "{self.state}" "demo" "."
# Verify unset hooks remained empty inside stage_app_archive
[[ -z "$AF_ARCHIVE_ROLLBACK_HOOK" ]]
[[ -z "$AF_ARCHIVE_ROLLBACK_SAFETY_HOOK" ]]
AF_ARCHIVE_ROLLBACK_HOOK="my_rollback_hook"
AF_ARCHIVE_ROLLBACK_SAFETY_HOOK="my_safety_hook"
exit 23
"""
        res = self._run_bash(body)
        self.assertEqual(res.returncode, 23, res.stderr)
        lines = events.read_text().splitlines()
        self.assertIn("regular_hook_ran", lines)
        self.assertIn("safety_hook_ran:true", lines)
        self.assertLess(lines.index("regular_hook_ran"), lines.index("safety_hook_ran:true"))
        # Safety hook cleared AF_ARCHIVE_PREVIOUS=false before restart phase -> unit not restarted.
        self.assertFalse(any(line == "systemctl restart demo" for line in lines))


if __name__ == "__main__":
    unittest.main()
