"""Fixture-only coverage for shipped marketplace lifecycle log retention."""

import fcntl
import importlib.util
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[1]
HELPER = ROOT / "deploy/log-retention.py"
SPEC = importlib.util.spec_from_file_location("marketplace_log_retention", HELPER)
retention = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(retention)


def shell_function(path, name):
    source = path.read_text()
    start = re.search(rf"^(?:function )?{re.escape(name)}\(\) \{{\n", source, re.MULTILINE)
    if start is None:
        raise AssertionError(f"Missing shell function {name}")
    return source[start.start():source.index("\n}\n", start.end()) + 3]


class LogRetentionTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="af-log-retention-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.logs = self.root / "logs"
        self.logs.mkdir(mode=0o750)

    def write(self, name, content, mode=0o600):
        path = self.logs / name
        path.write_bytes(content)
        path.chmod(mode)
        return path

    def rotate(self, max_bytes=64, keep=3):
        return retention.retain_logs(self.logs, max_bytes=max_bytes, keep=keep)

    def archive(self, name="install-sonarr.log", generation=1):
        return self.logs / f"{name}.af-retention.{generation}"

    def cli(self, *arguments):
        return subprocess.run([sys.executable, "-B", str(HELPER), "--log-dir", str(self.logs),
                               *arguments], capture_output=True, text=True, timeout=10)


    def test_already_enormous_log_copies_only_a_bounded_tail(self):
        path = self.write("install-sonarr.log", b"")
        with path.open("wb") as writer:
            writer.truncate(128 * 1024 * 1024)
            writer.seek(-64, os.SEEK_END)
            writer.write(b"tail" * 16)
        inode = path.stat().st_ino
        with mock.patch.object(retention.os, "pread", wraps=os.pread) as reads:
            self.assertEqual(self.rotate(), (1, []))
        self.assertEqual(sum(call.args[1] for call in reads.call_args_list), 64)
        self.assertEqual(self.archive().read_bytes(), b"tail" * 16)
        self.assertEqual(path.stat().st_size, 0)
        self.assertEqual(path.stat().st_ino, inode)

    def test_native_style_open_append_descriptor_survives_rotation(self):
        path = self.write("remove-sonarr.log", b"before\n" * 30)
        descriptor = os.open(path, os.O_WRONLY | os.O_APPEND)
        try:
            inode = os.fstat(descriptor).st_ino
            self.assertEqual(self.rotate(), (1, []))
            os.write(descriptor, b"native-after\n")
            self.assertEqual(os.fstat(descriptor).st_ino, inode)
            self.assertEqual(path.stat().st_ino, inode)
            self.assertEqual(path.read_bytes(), b"native-after\n")
        finally:
            os.close(descriptor)


    def test_active_symlink_is_rejected_and_other_safe_log_is_retained(self):
        victim = self.root / "victim"
        victim.write_bytes(b"private")
        (self.logs / "install-sonarr.log").symlink_to(victim)
        self.write("remove-sonarr.log", b"safe" * 40)
        rotated, errors = self.rotate()
        self.assertEqual(rotated, 1)
        self.assertEqual(len(errors), 1)
        self.assertEqual(victim.read_bytes(), b"private")
        self.assertTrue((self.logs / "install-sonarr.log").is_symlink())


    def test_active_path_replacement_cannot_truncate_a_symlink_target(self):
        active = self.write("install-sonarr.log", b"active" * 30)
        victim = self.root / "victim"
        victim.write_bytes(b"private")
        moved = self.logs / "operator-held.log"
        copy = retention._copy_tail

        def replace_during_copy(*arguments):
            copy(*arguments)
            active.rename(moved)
            active.symlink_to(victim)

        with mock.patch.object(retention, "_copy_tail", side_effect=replace_during_copy):
            rotated, errors = self.rotate()
        self.assertEqual((rotated, len(errors)), (0, 1))
        self.assertEqual(victim.read_bytes(), b"private")
        self.assertEqual(moved.read_bytes(), b"active" * 30)
        self.assertTrue(active.is_symlink())


class LogRetentionDeliveryTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="af-log-retention-delivery-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.current = self.root / "current"
        copied_deploy = self.current / "deploy"
        shutil.copytree(ROOT / "deploy", copied_deploy)
        copied_deploy.chmod(copied_deploy.stat().st_mode | stat.S_IWUSR)
        self.units = self.root / "units"
        self.commands = self.root / "commands.log"

    def restart(self, fail_start=False):
        body = ""
        for helper in (
            "install_packaged_unit",
            "is_managed_transcode_file",
            "logical_transcode_path",
            "escape_systemd_specifiers_sh",
            "atomic_write_transcode_file_if_changed",
            "parse_worker_exec_binary_sh",
            "reconcile_peer_transcode_state",
            "restart_systemd_units",
        ):
            body += shell_function(ROOT / "deploy/release-manager.sh", helper)
        body += "\nrestart_systemd_units\n"
        preamble = r'''
CURRENT_LINK="$1"
SYSTEMD_UNITS_DST="$2"
LOG_FILE="$3"
EFFECTIVE_RELEASE_ROOT="$4"
ENV_DIR="$4/etc/aetherflow"
verify_isolated_systemd_lifecycle_authorized() { :; }
log_info() { :; }
log_warn() { printf 'WARN %s\n' "$*" >&2; }
systemctl() {
    printf 'systemctl %s\n' "$*" >> "$LOG_FILE"
    [[ "$*" != 'start aetherflow-log-retention.service' || "${FAIL_START}" != fail ]]
}
pm2() { printf 'stubbed pm2 %s\n' "$*" >> "$LOG_FILE"; }
'''
        return subprocess.run(["bash", "-euc", preamble + body, "--", str(self.current),
                               str(self.units), str(self.commands), str(self.root)], capture_output=True, text=True,
                              timeout=10, env={**os.environ, "FAIL_START": "fail" if fail_start else "pass"})


class CommonShLogSymlinkTests(unittest.TestCase):
    def test_common_sh_log_refuses_symlink_and_hardlink(self):
        with tempfile.TemporaryDirectory(prefix="af-common-sh-") as tmp:
            root = Path(tmp)
            lock_dir = root / "lock"
            lock_dir.mkdir()
            env = {
                **os.environ,
                "LOCK_DIR": str(lock_dir),
                "MASTER_USER": "admin",
                "MASTER_PASS": "unit-test-fixture",
            }
            victim = root / "victim.txt"
            victim.write_text("UNTOUCHED\n")
            sym_log = root / "install-symlink.log"
            sym_log.symlink_to(victim)

            res = subprocess.run(
                [
                    "bash",
                    "-c",
                    'export LOGFILE="$1"; source "$2"; log "should-not-write"',
                    "--",
                    str(sym_log),
                    str(ROOT / "packages/common.sh"),
                ],
                env=env,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertEqual(victim.read_text(), "UNTOUCHED\n")

            hard_log = root / "install-hardlink.log"
            os.link(victim, hard_log)
            res_hard = subprocess.run(
                [
                    "bash",
                    "-c",
                    'export LOGFILE="$1"; source "$2"; log "should-not-write"',
                    "--",
                    str(hard_log),
                    str(ROOT / "packages/common.sh"),
                ],
                env=env,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertNotEqual(res_hard.returncode, 0)
            self.assertEqual(victim.read_text(), "UNTOUCHED\n")

            regular_log = root / "install-regular.log"
            res_ok = subprocess.run(
                [
                    "bash",
                    "-c",
                    'export LOGFILE="$1"; source "$2"; log "hello-hardened"; log "second-line"',
                    "--",
                    str(regular_log),
                    str(ROOT / "packages/common.sh"),
                ],
                env=env,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
            lines = regular_log.read_text().splitlines(keepends=True)
            self.assertEqual(len(lines), 2)
            self.assertTrue(lines[0].endswith("hello-hardened\n"))
            self.assertTrue(lines[1].endswith("second-line\n"))


if __name__ == "__main__":
    unittest.main()
