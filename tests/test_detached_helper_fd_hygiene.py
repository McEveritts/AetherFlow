"""Regression tests for inherited file descriptor hygiene in launch_detached_helper."""
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions  # noqa: E402


FD_LINK_RE = re.compile(r"\s(\d+)\s+->\s+(.+)$")


def _parse_proc_fd_listing(text):
    """Parse `LC_ALL=C ls -l /proc/<pid>/fd` output into {fd_int: target}."""
    fds = {}
    for line in text.splitlines():
        match = FD_LINK_RE.search(line)
        if match:
            fds[int(match.group(1))] = match.group(2).strip()
    return fds


def _pid_is_alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def _terminate_pid(pid):
    if pid is None:
        return
    for sig in (signal.SIGTERM, signal.SIGKILL):
        if not _pid_is_alive(pid):
            return
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            return
        deadline = time.monotonic() + 1.0
        while time.monotonic() < deadline:
            if not _pid_is_alive(pid):
                return
            time.sleep(0.02)


class DetachedHelperFdHygieneTests(unittest.TestCase):
    def _clean_env(self):
        return {
            k: v
            for k, v in os.environ.items()
            if k not in ("AF_TEST_DISABLE_DETACHED_HELPERS", "AF_MAINTENANCE_GUARD_FD")
        }

    def _write_probe(self, root):
        probe = root / "probe-fds.sh"
        probe.write_text(
            "#!/bin/bash\n"
            'pid_file="$1"\n'
            'fd_file="$2"\n'
            'env_file="$3"\n'
            'printf \'%s\\n\' "$$" > "$pid_file"\n'
            'printf \'%s\\n\' "${AF_MAINTENANCE_GUARD_FD-<UNSET>}" > "$env_file"\n'
            'LC_ALL=C ls -l "/proc/$$/fd" > "${fd_file}.tmp"\n'
            'mv -f "${fd_file}.tmp" "$fd_file"\n'
            "exec sleep 30\n",
            encoding="utf-8",
        )
        probe.chmod(0o755)
        return probe

    def _run_fd_hygiene_case(self, *, use_setsid):
        helper_src = common_functions("launch_detached_helper")
        with tempfile.TemporaryDirectory(prefix="af-detached-fd-hygiene-") as tmp:
            root = Path(tmp)
            probe = self._write_probe(root)
            lock_file = root / "app.lock"
            extra_file = root / "extra-input.txt"
            extra_file.write_text("extra-fd-payload\n", encoding="utf-8")
            maint_lock = root / "maintenance.lock"
            pid_file = root / "probe.pid"
            fd_file = root / "probe.fds"
            env_file = root / "probe.env"
            caller_fds_file = root / "caller.fds"

            env = self._clean_env()
            if use_setsid:
                self.assertIsNotNone(shutil.which("setsid"), "setsid must exist on Linux test host")
                branch_check = 'command -v setsid >/dev/null 2>&1'
            else:
                no_setsid_bin = root / "bin-no-setsid"
                no_setsid_bin.mkdir()
                for tool in ("bash", "flock", "ls", "mv", "sleep"):
                    resolved = shutil.which(tool)
                    self.assertIsNotNone(resolved, f"Required host binary missing: {tool}")
                    (no_setsid_bin / tool).symlink_to(resolved)
                env["PATH"] = str(no_setsid_bin)
                self.assertIsNone(shutil.which("setsid", path=env["PATH"]))
                branch_check = '! command -v setsid >/dev/null 2>&1'

            caller_script = (
                helper_src
                + "\n"
                + f"{branch_check}\n"
                + 'exec 9>"$1"\n'
                + "flock -n 9\n"
                + 'exec 7<"$2"\n'
                + 'exec 200>"$3"\n'
                + "flock -n 200\n"
                + "export AF_MAINTENANCE_GUARD_FD=200\n"
                + 'launch_detached_helper "$4" "$5" "$6" "$7"\n'
                + 'LC_ALL=C ls -l "/proc/$$/fd" > "$8"\n'
            )

            probe_pid = None
            try:
                proc = subprocess.run(
                    [
                        "bash",
                        "-euc",
                        caller_script,
                        "fd-hygiene-caller",
                        str(lock_file),
                        str(extra_file),
                        str(maint_lock),
                        str(probe),
                        str(pid_file),
                        str(fd_file),
                        str(env_file),
                        str(caller_fds_file),
                    ],
                    env=env,
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertEqual(proc.stderr, "", f"Unexpected stderr noise: {proc.stderr!r}")

                # Caller's own fds must remain untouched after launch_detached_helper returns.
                caller_fds = _parse_proc_fd_listing(caller_fds_file.read_text(encoding="utf-8"))
                self.assertIn(9, caller_fds)
                self.assertIn(7, caller_fds)
                self.assertIn(200, caller_fds)

                deadline = time.monotonic() + 10.0
                while time.monotonic() < deadline and not fd_file.exists():
                    time.sleep(0.02)
                self.assertTrue(fd_file.exists(), "Detached probe did not record its fd list in time")

                probe_pid = int(pid_file.read_text(encoding="utf-8").strip())
                self.assertTrue(_pid_is_alive(probe_pid), "Probe should still be sleeping during lock check")

                # (a) Probe must have no inherited fds > 2 (only its own script fd opened by bash).
                with self.subTest(check="probe_fd_list"):
                    probe_fds = _parse_proc_fd_listing(fd_file.read_text(encoding="utf-8"))
                    for std_fd in (0, 1, 2):
                        self.assertEqual(
                            probe_fds.get(std_fd),
                            "/dev/null",
                            f"Expected fd {std_fd} -> /dev/null: {probe_fds}",
                        )

                    probe_real = str(probe.resolve())
                    extra_fds = {
                        fd: target
                        for fd, target in probe_fds.items()
                        if fd > 2 and target != probe_real
                    }
                    self.assertEqual(
                        extra_fds,
                        {},
                        f"Detached helper inherited unexpected fds > 2: {extra_fds} (full={probe_fds})",
                    )
                    self.assertNotIn(9, probe_fds)
                    self.assertNotIn(7, probe_fds)
                    self.assertNotIn(200, probe_fds)
                    self.assertEqual(env_file.read_text(encoding="utf-8").strip(), "<UNSET>")

                # (b) While the detached probe is still sleeping, acquiring flock -n on both locks must succeed.
                with self.subTest(check="lock_reacquisition_while_probe_sleeps"):
                    self.assertTrue(_pid_is_alive(probe_pid), "Probe exited before flock check")
                    second_lock = subprocess.run(
                        [
                            "bash",
                            "-euc",
                            'exec 9>"$1"; flock -n 9',
                            "second-installer",
                            str(lock_file),
                        ],
                        capture_output=True,
                        text=True,
                        timeout=5,
                    )
                    self.assertEqual(
                        second_lock.returncode,
                        0,
                        f"Second flock -n on app.lock failed while detached probe (pid={probe_pid}) was sleeping: "
                        f"{second_lock.stdout}{second_lock.stderr}",
                    )

                    cli_flock = subprocess.run(
                        ["flock", "-n", str(lock_file), "true"],
                        capture_output=True,
                        text=True,
                        timeout=5,
                    )
                    self.assertEqual(cli_flock.returncode, 0, cli_flock.stdout + cli_flock.stderr)

                    maint_flock = subprocess.run(
                        ["flock", "-n", str(maint_lock), "true"],
                        capture_output=True,
                        text=True,
                        timeout=5,
                    )
                    self.assertEqual(maint_flock.returncode, 0, maint_flock.stdout + maint_flock.stderr)
                    self.assertTrue(_pid_is_alive(probe_pid), "Probe exited during flock check")
            finally:
                if probe_pid is None and pid_file.exists():
                    try:
                        probe_pid = int(pid_file.read_text(encoding="utf-8").strip())
                    except ValueError:
                        probe_pid = None
                _terminate_pid(probe_pid)

    def test_detached_helper_closes_inherited_fds_with_setsid(self):
        self._run_fd_hygiene_case(use_setsid=True)

    def test_detached_helper_closes_inherited_fds_without_setsid(self):
        self._run_fd_hygiene_case(use_setsid=False)

    def test_detached_helper_handles_noglob_failglob_and_caller_fd_close_workaround(self):
        self._run_glob_options_case(
            "GLOBIGNORE='*'\n",
            'launch_detached_helper "$3" "$4" "$5" "$6" 9>&-\n',
        )

    def test_detached_helper_handles_globignore_shadowed_by_caller_local(self):
        # One `unset` only drops the caller's local and re-exposes the exported '*'.
        self._run_glob_options_case(
            "export GLOBIGNORE='*'\n"
            "caller() { local GLOBIGNORE='*.txt'; launch_detached_helper \"$@\"; }\n",
            'caller "$3" "$4" "$5" "$6"\n',
        )

    def _run_glob_options_case(self, glob_setup, call_line):
        helper_src = common_functions("launch_detached_helper")
        with tempfile.TemporaryDirectory(prefix="af-detached-fd-opts-") as tmp:
            root = Path(tmp)
            probe = self._write_probe(root)
            lock_file = root / "app.lock"
            extra_file = root / "extra.txt"
            extra_file.write_text("x\n", encoding="utf-8")
            pid_file = root / "probe.pid"
            fd_file = root / "probe.fds"
            env_file = root / "probe.env"

            script = (
                helper_src
                + "\n"
                + "set -f\n"
                + "shopt -s failglob\n"
                + glob_setup
                + 'exec 9>"$1"\n'
                + "flock -n 9\n"
                + 'exec 7<"$2"\n'
                + call_line
            )

            probe_pid = None
            try:
                proc = subprocess.run(
                    [
                        "bash",
                        "-euc",
                        script,
                        "fd-opts-caller",
                        str(lock_file),
                        str(extra_file),
                        str(probe),
                        str(pid_file),
                        str(fd_file),
                        str(env_file),
                    ],
                    env=self._clean_env(),
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertEqual(proc.stderr, "", f"Unexpected stderr noise: {proc.stderr!r}")

                deadline = time.monotonic() + 10.0
                while time.monotonic() < deadline and not fd_file.exists():
                    time.sleep(0.02)
                self.assertTrue(fd_file.exists(), "Detached probe did not run under set -f / failglob")
                probe_pid = int(pid_file.read_text(encoding="utf-8").strip())

                probe_fds = _parse_proc_fd_listing(fd_file.read_text(encoding="utf-8"))
                probe_real = str(probe.resolve())
                extra_fds = {fd: target for fd, target in probe_fds.items() if fd > 2 and target != probe_real}
                self.assertEqual(extra_fds, {}, f"Unexpected inherited fds under set -f: {extra_fds}")
                self.assertNotIn(7, probe_fds)
                self.assertNotIn(9, probe_fds)
            finally:
                if probe_pid is None and pid_file.exists():
                    try:
                        probe_pid = int(pid_file.read_text(encoding="utf-8").strip())
                    except ValueError:
                        probe_pid = None
                _terminate_pid(probe_pid)

    def test_detached_helper_preserves_maintenance_fd_validation_and_opt_out(self):
        helper_src = common_functions("launch_detached_helper")
        with tempfile.TemporaryDirectory(prefix="af-detached-fd-guard-") as tmp:
            root = Path(tmp)
            marker = root / "ran.marker"
            probe = root / "probe.sh"
            probe.write_text('#!/bin/bash\nprintf "ran\\n" > "$1"\n', encoding="utf-8")
            probe.chmod(0o755)

            for bad_fd in ("0", "2", "not-a-number"):
                res = subprocess.run(
                    [
                        "bash",
                        "-euc",
                        helper_src + '\nlaunch_detached_helper "$1" "$2"\n',
                        "bad-guard-fd",
                        str(probe),
                        str(marker),
                    ],
                    env={**self._clean_env(), "AF_MAINTENANCE_GUARD_FD": bad_fd},
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                self.assertNotEqual(res.returncode, 0, f"Invalid AF_MAINTENANCE_GUARD_FD={bad_fd!r} must fail")
            time.sleep(0.15)
            self.assertFalse(marker.exists(), "Invalid AF_MAINTENANCE_GUARD_FD must not launch helper")

            # Opt-out must still short-circuit first.
            opt_out = subprocess.run(
                [
                    "bash",
                    "-euc",
                    helper_src + '\nlaunch_detached_helper "$1" "$2"\n',
                    "opt-out-first",
                    str(probe),
                    str(marker),
                ],
                env={
                    **self._clean_env(),
                    "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
                    "AF_MAINTENANCE_GUARD_FD": "not-a-number",
                },
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(opt_out.returncode, 0, opt_out.stdout + opt_out.stderr)
            time.sleep(0.15)
            self.assertFalse(marker.exists())


if __name__ == "__main__":
    unittest.main()
