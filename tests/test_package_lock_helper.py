"""Unit and regression tests for af_open_package_lock."""

from __future__ import annotations

import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import stage_common_sh_into  # noqa: E402


def _make_sandbox_root(prefix: str = "af-pkglock-test-") -> tuple[tempfile.TemporaryDirectory[str], Path]:
    tmp = tempfile.TemporaryDirectory(prefix=prefix, dir="/var/tmp")
    root = Path(tmp.name)
    root.chmod(0o755)
    for rel in ("install", "run", "run/lock", "var/log/aetherflow"):
        d = root / rel
        d.mkdir(parents=True, exist_ok=True)
        d.chmod(0o755)
    return tmp, root


class PackageLockHelperTests(unittest.TestCase):
    def _stage_common(self, root: Path) -> Path:
        return stage_common_sh_into(root / "packages", rebase_root=root)

    def _base_env(self, root: Path, **extra: str) -> dict[str, str]:
        env = {
            k: v
            for k, v in os.environ.items()
            if k
            not in (
                "AF_TEST_LOCK_EXPECTED_UID",
                "AF_TEST_LOCK_EXPECTED_GID",
                "AETHERFLOW_FS_ROOT",
                "AETHERFLOW_INSTALL_ROOT",
                "AF_TEST_DISABLE_DETACHED_HELPERS",
                "AF_CERTBOT_SYNC_BIN",
                "AF_MAINTENANCE_GUARD_FD",
            )
        }
        env.update(
            {
                "LOCK_DIR": str(root / "install"),
                "LOGFILE": str(root / "var/log/aetherflow/test-lock.log"),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
                # Without these, every run generates and stores a new set of credentials.
                "MASTER_USER": "fixture-user",
                "MASTER_PASS": "fixture-password",
            }
        )
        env.update(extra)
        return env

    def _run_bash(self, common_sh: Path, root: Path, body: str, **extra_env: str) -> subprocess.CompletedProcess[str]:
        script = f'source "{common_sh}"\n{body}\n'
        return subprocess.run(
            ["bash", "-euo", "pipefail", "-c", script],
            env=self._base_env(root, **extra_env),
            capture_output=True,
            text=True,
            timeout=15,
        )


    def test_creates_lock_dir_0700_and_preserves_existing_run_aetherflow_mode(self) -> None:
        tmp, root = _make_sandbox_root()
        self.addCleanup(tmp.cleanup)
        common_sh = self._stage_common(root)

        # First use on fresh /run (tmpfs after reboot) under permissive host umask 0002.
        res1 = self._run_bash(
            common_sh,
            root,
            'umask 0002\naf_open_package_lock "bitmagnet" 9\nflock -n 9\n',
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        run_af = root / "run/aetherflow"
        lock_dir = run_af / "locks"
        lock_file = lock_dir / "aetherflow-bitmagnet.lock"
        self.assertEqual(stat.S_IMODE(run_af.lstat().st_mode), 0o750)
        self.assertEqual(stat.S_IMODE(lock_dir.lstat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(lock_file.lstat().st_mode), 0o600)
        self.assertEqual(lock_dir.lstat().st_uid, os.geteuid())
        self.assertEqual(lock_dir.lstat().st_gid, os.getegid())

        # Existing /run/aetherflow mode (e.g. 0755 or 0750 from af-runner) must be preserved,
        # and pre-existing 0755 /run/aetherflow/locks must be accepted without mutating it.
        run_af.chmod(0o755)
        lock_dir.chmod(0o755)
        res2 = self._run_bash(
            common_sh,
            root,
            'af_open_package_lock "bitmagnet" 9\nflock -n 9\n',
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(stat.S_IMODE(run_af.lstat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE(lock_dir.lstat().st_mode), 0o755)

        # Also works on an empty tmpfs where even /run is absent initially.
        shutil.rmtree(root / "run")
        res3 = self._run_bash(
            common_sh,
            root,
            'af_open_package_lock "bitmagnet" 9\nflock -n 9\n',
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(stat.S_IMODE((root / "run/aetherflow/locks").lstat().st_mode), 0o700)

    def test_refuses_symlinked_writable_or_wrong_owner_dirs_and_files(self) -> None:
        # 1. Symlinked /run/aetherflow
        tmp, root = _make_sandbox_root()
        self.addCleanup(tmp.cleanup)
        common_sh = self._stage_common(root)
        real_target = root / "elsewhere"
        real_target.mkdir(mode=0o700)
        real_target.chmod(0o700)
        (root / "run/aetherflow").symlink_to(real_target)
        res = self._run_bash(common_sh, root, 'af_open_package_lock "miniflux" 9')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("symlink", (res.stdout + res.stderr).lower())
        self.assertFalse((real_target / "locks").exists())

        # 2. Symlinked /run/aetherflow/locks
        tmp2, root2 = _make_sandbox_root()
        self.addCleanup(tmp2.cleanup)
        common_sh2 = self._stage_common(root2)
        run_af2 = root2 / "run/aetherflow"
        run_af2.mkdir(mode=0o750)
        run_af2.chmod(0o750)
        target2 = root2 / "decoy-locks"
        target2.mkdir(mode=0o700)
        target2.chmod(0o700)
        (run_af2 / "locks").symlink_to(target2)
        res = self._run_bash(common_sh2, root2, 'af_open_package_lock "miniflux" 9')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("symlink", (res.stdout + res.stderr).lower())
        self.assertFalse((target2 / "aetherflow-miniflux.lock").exists())

        # 3. Group-writable and world-writable /run/aetherflow
        for bad_mode in (0o770, 0o775, 0o777, 0o2750):
            tmp3, root3 = _make_sandbox_root()
            self.addCleanup(tmp3.cleanup)
            common_sh3 = self._stage_common(root3)
            run_af3 = root3 / "run/aetherflow"
            run_af3.mkdir(mode=0o750)
            run_af3.chmod(bad_mode)
            res = self._run_bash(common_sh3, root3, 'af_open_package_lock "miniflux" 9')
            self.assertNotEqual(res.returncode, 0, f"Expected refusal for /run/aetherflow mode {bad_mode:04o}")
            self.assertIn("refusing", (res.stdout + res.stderr).lower())
            self.assertFalse((run_af3 / "locks").exists())

        # 4. Group-writable, world-writable, or non-0700/0755 /run/aetherflow/locks
        for bad_mode in (0o770, 0o775, 0o777, 0o1777, 0o750):
            tmp4, root4 = _make_sandbox_root()
            self.addCleanup(tmp4.cleanup)
            common_sh4 = self._stage_common(root4)
            run_af4 = root4 / "run/aetherflow"
            run_af4.mkdir(mode=0o750)
            run_af4.chmod(0o750)
            ld4 = run_af4 / "locks"
            ld4.mkdir(mode=0o700)
            ld4.chmod(bad_mode)
            res = self._run_bash(common_sh4, root4, 'af_open_package_lock "miniflux" 9')
            self.assertNotEqual(res.returncode, 0, f"Expected refusal for locks dir mode {bad_mode:04o}")
            self.assertIn("refusing", (res.stdout + res.stderr).lower())
            self.assertFalse((ld4 / "aetherflow-miniflux.lock").exists())

        # 5. Non-root-owned /run/aetherflow (uid mismatch), and a /run/aetherflow/locks gid mismatch that
        #    cannot be repaired (an unprivileged fchown to gid 0 fails, so the helper must still refuse).
        if os.geteuid() != 0:
            tmp5, root5 = _make_sandbox_root()
            self.addCleanup(tmp5.cleanup)
            common_sh5 = self._stage_common(root5)
            run_af5 = root5 / "run/aetherflow"
            run_af5.mkdir(mode=0o750)
            run_af5.chmod(0o750)
            ld5 = run_af5 / "locks"
            ld5.mkdir(mode=0o700)
            ld5.chmod(0o700)

            res_uid = self._run_bash(
                common_sh5,
                root5,
                'af_open_package_lock "miniflux" 9',
                AF_TEST_LOCK_EXPECTED_UID="0",
            )
            self.assertNotEqual(res_uid.returncode, 0)
            self.assertIn("non-root owned lock parent directory", (res_uid.stdout + res_uid.stderr).lower())

            res_gid = self._run_bash(
                common_sh5,
                root5,
                'af_open_package_lock "miniflux" 9',
                AF_TEST_LOCK_EXPECTED_GID="0",
            )
            self.assertNotEqual(res_gid.returncode, 0)
            self.assertIn("not owned by root:root", (res_gid.stdout + res_gid.stderr).lower())

            # Also verify lock_dir uid mismatch specifically (when run_dir passes uid=0) and
            # lock_file uid mismatch specifically (when run_dir and lock_dir both pass uid=0).
            lf5 = ld5 / "aetherflow-miniflux.lock"
            lf5.touch(mode=0o600)
            lf5.chmod(0o600)
            shim_bin = root5 / "uid-shim-bin"
            shim_bin.mkdir(mode=0o755)
            shim_bin.chmod(0o755)
            shim_py = shim_bin / "python3"
            shim_py.write_text(
                f"#!{sys.executable}\n"
                "import os, sys\n"
                "target_ino = int(os.environ['AF_SIM_FOREIGN_INO'])\n"
                "real_fstat = os.fstat\n"
                "class _FakeStat:\n"
                "    def __init__(self, st, uid, gid):\n"
                "        self._st = st\n"
                "        self.st_uid = uid\n"
                "        self.st_gid = gid\n"
                "    def __getattr__(self, name):\n"
                "        return getattr(self._st, name)\n"
                "def _wrapped_fstat(fd):\n"
                "    st = real_fstat(fd)\n"
                "    if st.st_ino == target_ino:\n"
                "        return _FakeStat(st, 65534, 0)\n"
                "    return _FakeStat(st, 0, 0)\n"
                "os.geteuid = lambda: 0\n"
                "os.getegid = lambda: 0\n"
                "os.fstat = _wrapped_fstat\n"
                "src = sys.stdin.read()\n"
                "sys.argv = ['-', *sys.argv[3:]]\n"
                "exec(compile(src, '<pkglock>', 'exec'), {'__name__': '__main__'})\n",
                encoding="utf-8",
            )
            shim_py.chmod(0o755)

            res_ld_uid = self._run_bash(
                common_sh5,
                root5,
                f'export PATH="{shim_bin}:$PATH"\naf_open_package_lock "miniflux" 9',
                AF_SIM_FOREIGN_INO=str(ld5.lstat().st_ino),
            )
            self.assertNotEqual(res_ld_uid.returncode, 0)
            self.assertIn("not owned by root:root", (res_ld_uid.stdout + res_ld_uid.stderr).lower())
            self.assertIn("uid=65534", (res_ld_uid.stdout + res_ld_uid.stderr).lower())

            res_lf_uid = self._run_bash(
                common_sh5,
                root5,
                f'export PATH="{shim_bin}:$PATH"\naf_open_package_lock "miniflux" 9',
                AF_SIM_FOREIGN_INO=str(lf5.lstat().st_ino),
            )
            self.assertNotEqual(res_lf_uid.returncode, 0)
            self.assertIn("not owned by root:root", (res_lf_uid.stdout + res_lf_uid.stderr).lower())
            self.assertIn("uid=65534", (res_lf_uid.stdout + res_lf_uid.stderr).lower())

        # 6. Symlinked, hardlinked, FIFO, and group-writable lock file inside /run/aetherflow/locks
        tmp6, root6 = _make_sandbox_root()
        self.addCleanup(tmp6.cleanup)
        common_sh6 = self._stage_common(root6)
        run_af6 = root6 / "run/aetherflow"
        run_af6.mkdir(mode=0o750)
        run_af6.chmod(0o750)
        ld6 = run_af6 / "locks"
        ld6.mkdir(mode=0o700)
        ld6.chmod(0o700)
        lf6 = ld6 / "aetherflow-miniflux.lock"

        # 6a. Symlinked lock file
        victim = root6 / "victim.txt"
        victim.write_text("untouched\n", encoding="utf-8")
        lf6.symlink_to(victim)
        res = self._run_bash(common_sh6, root6, 'af_open_package_lock "miniflux" 9')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("symlink", (res.stdout + res.stderr).lower())
        lf6.unlink()

        # 6b. Hardlinked lock file
        os.link(victim, lf6)
        res = self._run_bash(common_sh6, root6, 'af_open_package_lock "miniflux" 9')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("hardlinked", (res.stdout + res.stderr).lower())
        lf6.unlink()

        # 6c. FIFO lock file
        os.mkfifo(lf6, 0o600)
        res = self._run_bash(common_sh6, root6, 'af_open_package_lock "miniflux" 9')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("non-regular", (res.stdout + res.stderr).lower())
        lf6.unlink()

        # 6d. Group-writable lock file
        lf6.touch(mode=0o600)
        lf6.chmod(0o660)
        res = self._run_bash(common_sh6, root6, 'af_open_package_lock "miniflux" 9')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("writable", (res.stdout + res.stderr).lower())

        # 7. Unsafe app names and invalid fd numbers are rejected in a clean sandbox
        # (including 64-bit wraparound 2^64+9 = 18446744073709551625).
        tmp7, root7 = _make_sandbox_root()
        self.addCleanup(tmp7.cleanup)
        common_sh7 = self._stage_common(root7)
        for bad_call, expected_msg in (
            ('af_open_package_lock "../escape" 9', "Refusing unsafe package lock name"),
            ('af_open_package_lock "a/b" 9', "Refusing unsafe package lock name"),
            ('af_open_package_lock "" 9', "Refusing unsafe package lock name"),
            ('af_open_package_lock "miniflux" 2', "Refusing unsafe package lock file descriptor"),
            ('af_open_package_lock "miniflux" 256', "Refusing unsafe package lock file descriptor"),
            ('af_open_package_lock "miniflux" 999', "Refusing unsafe package lock file descriptor"),
            ('af_open_package_lock "miniflux" 09', "Refusing unsafe package lock file descriptor"),
            ('af_open_package_lock "miniflux" 18446744073709551625', "Refusing unsafe package lock file descriptor"),
        ):
            res = self._run_bash(common_sh7, root7, bad_call)
            self.assertNotEqual(res.returncode, 0, f"Expected refusal for: {bad_call}")
            self.assertIn(expected_msg, res.stdout + res.stderr, f"Wrong error for {bad_call}: {res.stdout + res.stderr}")

        # Note: the production real-`/run` parent ownership/mode check in af_open_package_lock
        # (`is_root and str(run_dir) == "/" + "run/aetherflow"`) only executes against literal
        # host `/run` at euid 0 and intentionally cannot be exercised in unprivileged /var/tmp sandboxes.

    def test_root_ignores_test_uid_gid_overrides(self) -> None:
        tmp, root = _make_sandbox_root()
        self.addCleanup(tmp.cleanup)
        common_sh = self._stage_common(root)

        run_af = root / "run/aetherflow"
        run_af.mkdir(mode=0o750)
        run_af.chmod(0o750)
        lock_dir = run_af / "locks"
        lock_dir.mkdir(mode=0o700)
        lock_dir.chmod(0o700)
        lock_file = lock_dir / "aetherflow-miniflux.lock"
        lock_file.touch(mode=0o600)
        lock_file.chmod(0o600)

        shim_bin = root / "root-override-shim"
        shim_bin.mkdir(mode=0o755)
        shim_bin.chmod(0o755)
        shim_py = shim_bin / "python3"
        shim_py.write_text(
            f"#!{sys.executable}\n"
            "import os, sys\n"
            "real_fstat = os.fstat\n"
            "class _RootStat:\n"
            "    def __init__(self, st):\n"
            "        self._st = st\n"
            "        self.st_uid = 0\n"
            "        self.st_gid = 0\n"
            "    def __getattr__(self, name):\n"
            "        return getattr(self._st, name)\n"
            "os.geteuid = lambda: 0\n"
            "os.getegid = lambda: 0\n"
            "os.fstat = lambda fd: _RootStat(real_fstat(fd))\n"
            "src = sys.stdin.read()\n"
            "sys.argv = ['-', *sys.argv[3:]]\n"
            "exec(compile(src, '<pkglock>', 'exec'), {'__name__': '__main__'})\n",
            encoding="utf-8",
        )
        shim_py.chmod(0o755)

        res = self._run_bash(
            common_sh,
            root,
            f'export PATH="{shim_bin}:$PATH"\naf_open_package_lock "miniflux" 9\nflock -n 9\necho OPENED\n',
            AF_TEST_LOCK_EXPECTED_UID="4242",
            AF_TEST_LOCK_EXPECTED_GID="4242",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("OPENED", res.stdout)


    def test_regroup_never_launders_unsafe_lock_dir_or_file_modes(self) -> None:
        # The gid self-heal must run only after the strict mode checks: a regrouped
        # group-writable (or otherwise non-0700/0755) locks/ dir, or a group-writable
        # lock file, must still fail closed and must not be re-grouped or re-moded.
        alt_gid = next((g for g in os.getgroups() if g != os.getegid()), None)
        if alt_gid is None:
            self.skipTest("Requires at least one supplementary group on the test runner")
        for dir_mode, file_mode, needle in (
            (0o770, None, "Refusing unsafe lock directory"),
            (0o750, None, "Refusing unsafe lock directory"),
            (0o700, 0o660, "Refusing group- or world-writable package lock file"),
        ):
            tmp, root = _make_sandbox_root()
            self.addCleanup(tmp.cleanup)
            common_sh = self._stage_common(root)
            run_af = root / "run/aetherflow"
            run_af.mkdir(mode=0o750)
            run_af.chmod(0o750)
            lock_dir = run_af / "locks"
            lock_dir.mkdir(mode=0o700)
            lock_dir.chmod(dir_mode)
            target, target_mode = lock_dir, dir_mode
            if file_mode is not None:
                target, target_mode = lock_dir / "aetherflow-miniflux.lock", file_mode
                target.touch(mode=0o600)
                target.chmod(file_mode)
            for p in {run_af, lock_dir, target}:
                os.chown(p, -1, alt_gid)

            res = self._run_bash(common_sh, root, 'af_open_package_lock "miniflux" 9')
            label = f"dir={dir_mode:04o} file={file_mode:04o}" if file_mode else f"dir={dir_mode:04o}"
            self.assertNotEqual(res.returncode, 0, f"{label}: {res.stdout + res.stderr}")
            self.assertIn(needle, res.stdout + res.stderr, label)
            self.assertEqual(target.lstat().st_gid, alt_gid, f"{label}: re-grouped before refusing")
            self.assertEqual(stat.S_IMODE(target.lstat().st_mode), target_mode, f"{label}: re-moded")


    def test_concurrent_holders_are_serialized(self) -> None:
        self.assertIsNotNone(shutil.which("flock"), "host flock binary required")
        tmp, root = _make_sandbox_root()
        self.addCleanup(tmp.cleanup)
        common_sh = self._stage_common(root)
        ready_flag = root / "holder.ready"

        holder_script = (
            f'source "{common_sh}"\n'
            'af_open_package_lock "palate" 9\n'
            'flock -n 9\n'
            f'printf "locked\\n" > "{ready_flag}"\n'
            'sleep 5\n'
        )
        holder = subprocess.Popen(
            ["bash", "-euo", "pipefail", "-c", holder_script],
            env=self._base_env(root),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline and not ready_flag.exists():
                self.assertIsNone(holder.poll(), "Holder exited before acquiring lock")
                time.sleep(0.02)
            self.assertTrue(ready_flag.exists(), "Holder failed to signal lock acquisition")

            contender = self._run_bash(
                common_sh,
                root,
                'af_open_package_lock "palate" 9\nflock -n 9 || { print_error "Another Palate operation is running."; exit 1; }\n',
            )
            self.assertNotEqual(contender.returncode, 0)
            self.assertIn("Another Palate operation is running.", contender.stdout + contender.stderr)
        finally:
            holder.terminate()
            try:
                holder.wait(timeout=5)
            except subprocess.TimeoutExpired:
                holder.kill()
                holder.wait(timeout=5)
            if holder.stdout is not None:
                holder.stdout.close()
            if holder.stderr is not None:
                holder.stderr.close()

        after = self._run_bash(
            common_sh,
            root,
            'af_open_package_lock "palate" 9\nflock -n 9\n',
        )
        self.assertEqual(after.returncode, 0, after.stdout + after.stderr)


if __name__ == "__main__":
    unittest.main()
