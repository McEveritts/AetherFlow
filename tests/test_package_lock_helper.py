"""Unit and regression tests for af_open_package_lock."""

from __future__ import annotations

import fcntl
import os
from pathlib import Path
import re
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

    def test_precreated_old_run_lock_file_does_not_block_helper(self) -> None:
        tmp, root = _make_sandbox_root()
        self.addCleanup(tmp.cleanup)
        common_sh = self._stage_common(root)

        # Simulate an attacker pre-creating the legacy /run/lock/aetherflow-<app>.lock
        # as an unwritable file (or dangling symlink) inside sticky 1777 /run/lock.
        old_lock = root / "run/lock/aetherflow-miniflux.lock"
        old_lock.write_text("squatted\n", encoding="utf-8")
        old_lock.chmod(0o000)
        self.addCleanup(lambda: old_lock.chmod(0o600) if old_lock.exists() else None)

        res = self._run_bash(
            common_sh,
            root,
            'af_open_package_lock "miniflux" 9\nflock -n 9\nreadlink /proc/$$/fd/9\n',
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        expected_lock = root / "run/aetherflow/locks/aetherflow-miniflux.lock"
        self.assertEqual(res.stdout.strip(), str(expected_lock))
        self.assertTrue(expected_lock.is_file())
        # Legacy path was never modified or opened.
        self.assertEqual(stat.S_IMODE(old_lock.lstat().st_mode), 0o000)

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

    def test_repairs_regrouped_tree_after_runtime_directory_chgrp(self) -> None:
        alt_gid = next((g for g in os.getgroups() if g != os.getegid()), None)
        if alt_gid is None:
            self.skipTest("Requires at least one supplementary group on the test runner")

        tmp, root = _make_sandbox_root()
        self.addCleanup(tmp.cleanup)
        common_sh = self._stage_common(root)

        # 1. First use before aetherflow-runner starts creates /run/aetherflow/locks/aetherflow-miniflux.lock.
        res1 = self._run_bash(common_sh, root, 'af_open_package_lock "miniflux" 9\nflock -n 9\n')
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        # 2. Simulate systemd RuntimeDirectory=aetherflow + Group=aetherflow recursively re-grouping the tree.
        run_af = root / "run/aetherflow"
        lock_dir = run_af / "locks"
        miniflux_lock = lock_dir / "aetherflow-miniflux.lock"
        for p in (run_af, lock_dir, miniflux_lock):
            os.chown(p, -1, alt_gid)
        run_af.chmod(0o750)
        self.assertEqual(lock_dir.lstat().st_gid, alt_gid)
        self.assertEqual(miniflux_lock.lstat().st_gid, alt_gid)

        # 3. Existing app (miniflux) and a new app (bitmagnet) must both self-heal gid and lock cleanly.
        res2 = self._run_bash(common_sh, root, 'af_open_package_lock "miniflux" 9\nflock -n 9\n')
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(lock_dir.lstat().st_gid, os.getegid())
        self.assertEqual(miniflux_lock.lstat().st_gid, os.getegid())
        # Top-level /run/aetherflow keeps the runner's group untouched.
        self.assertEqual(run_af.lstat().st_gid, alt_gid)
        self.assertEqual(stat.S_IMODE(run_af.lstat().st_mode), 0o750)

        # Re-group locks/ again to verify creating a brand-new lock file (bitmagnet) in a regrouped dir works.
        os.chown(lock_dir, -1, alt_gid)
        res3 = self._run_bash(common_sh, root, 'af_open_package_lock "bitmagnet" 9\nflock -n 9\n')
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        self.assertEqual(lock_dir.lstat().st_gid, os.getegid())
        self.assertEqual((lock_dir / "aetherflow-bitmagnet.lock").lstat().st_gid, os.getegid())

    def test_first_use_race_with_different_egid_and_root_aetherflow_group_creation(self) -> None:
        # Part A: Concurrent first-use race when a runner-spawned job (different egid) created
        # locks/ and the lock file with supplementary gid before fchown(0, 0).
        alt_gid = next((g for g in os.getgroups() if g != os.getegid()), None)
        if alt_gid is not None:
            tmp, root = _make_sandbox_root()
            self.addCleanup(tmp.cleanup)
            common_sh = self._stage_common(root)

            run_af = root / "run/aetherflow"
            run_af.mkdir(mode=0o750)
            run_af.chmod(0o750)
            os.chown(run_af, -1, alt_gid)
            lock_dir = run_af / "locks"
            lock_dir.mkdir(mode=0o700)
            lock_dir.chmod(0o700)
            os.chown(lock_dir, -1, alt_gid)
            lock_file = lock_dir / "aetherflow-miniflux.lock"
            lock_file.touch(mode=0o600)
            lock_file.chmod(0o600)
            os.chown(lock_file, -1, alt_gid)

            procs = []
            for idx in range(6):
                script = (
                    f'source "{common_sh}"\n'
                    'af_open_package_lock "miniflux" 9 || { echo "PREP_FAIL"; exit 2; }\n'
                    'if flock -n 9; then echo "WIN"; sleep 0.4; else echo "BUSY"; fi\n'
                )
                procs.append(
                    subprocess.Popen(
                        ["bash", "-euo", "pipefail", "-c", script],
                        env=self._base_env(root),
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                )
            outputs = []
            for p in procs:
                out, err = p.communicate(timeout=15)
                self.assertEqual(p.returncode, 0, f"Unexpected rc={p.returncode}: {out}{err}")
                self.assertNotIn("PREP_FAIL", out + err)
                outputs.append(out.strip())
            self.assertEqual(outputs.count("WIN"), 1, f"Expected exactly 1 lock winner, got: {outputs}")
            self.assertEqual(lock_dir.lstat().st_gid, os.getegid())
            self.assertEqual(lock_file.lstat().st_gid, os.getegid())

        # Part B: When creating /run/aetherflow as root, use the `aetherflow` group if present
        # and fall back to root:root (gid 0) when absent; locks/ and lock files always get 0:0.
        for has_group, expected_run_gid in ((True, 987), (False, 0)):
            tmp_g, root_g = _make_sandbox_root()
            self.addCleanup(tmp_g.cleanup)
            common_sh_g = self._stage_common(root_g)
            fchown_log = root_g / "fchown.log"
            shim_bin = root_g / "grp-shim"
            shim_bin.mkdir(mode=0o755)
            shim_bin.chmod(0o755)
            shim_py = shim_bin / "python3"
            shim_py.write_text(
                f"#!{sys.executable}\n"
                "import grp, os, sys, types\n"
                f"log_path = {str(fchown_log)!r}\n"
                f"has_group = {has_group!r}\n"
                "real_fstat = os.fstat\n"
                "class _RootStat:\n"
                "    def __init__(self, st):\n"
                "        self._st = st\n"
                "        self.st_uid = 0\n"
                "        self.st_gid = 0\n"
                "    def __getattr__(self, name):\n"
                "        return getattr(self._st, name)\n"
                "def _fake_getgrnam(name):\n"
                "    if name == 'aetherflow' and has_group:\n"
                "        return types.SimpleNamespace(gr_gid=987)\n"
                "    raise KeyError(name)\n"
                "def _fake_fchown(fd, uid, gid):\n"
                "    target = os.readlink(f'/proc/self/fd/{fd}')\n"
                "    with open(log_path, 'a', encoding='utf-8') as fh:\n"
                "        fh.write(f'{os.path.basename(target)}:{uid}:{gid}\\n')\n"
                "os.geteuid = lambda: 0\n"
                "os.getegid = lambda: 0\n"
                "os.fstat = lambda fd: _RootStat(real_fstat(fd))\n"
                "os.fchown = _fake_fchown\n"
                "grp.getgrnam = _fake_getgrnam\n"
                "src = sys.stdin.read()\n"
                "sys.argv = ['-', *sys.argv[3:]]\n"
                "exec(compile(src, '<pkglock>', 'exec'), {'__name__': '__main__'})\n",
                encoding="utf-8",
            )
            shim_py.chmod(0o755)

            res_g = self._run_bash(
                common_sh_g,
                root_g,
                f'export PATH="{shim_bin}:$PATH"\naf_open_package_lock "miniflux" 9\nflock -n 9\n',
            )
            self.assertEqual(res_g.returncode, 0, res_g.stdout + res_g.stderr)
            recorded = fchown_log.read_text(encoding="utf-8").splitlines()
            self.assertIn(f"aetherflow:0:{expected_run_gid}", recorded)
            self.assertIn("locks:0:0", recorded)
            self.assertIn("aetherflow-miniflux.lock:0:0", recorded)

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

    def test_root_fchown_failures_fail_closed_with_one_clean_line(self) -> None:
        # Simulated root: a failing gid heal on an existing lock file, or a failing
        # fchown while configuring a freshly created locks/ dir or lock file, must
        # fail closed with a single [ERROR] line (no traceback, no fail-open).
        for precreate_dir, precreate_file, fail_name, needle in (
            (True, True, "aetherflow-miniflux.lock", "not owned by root:root"),
            (False, False, "locks", "Failed to configure lock directory"),
            (True, False, "aetherflow-miniflux.lock", "Failed to configure package lock file"),
        ):
            tmp, root = _make_sandbox_root()
            self.addCleanup(tmp.cleanup)
            common_sh = self._stage_common(root)
            run_af = root / "run/aetherflow"
            run_af.mkdir(mode=0o750)
            run_af.chmod(0o750)
            lock_dir = run_af / "locks"
            lock_file = lock_dir / "aetherflow-miniflux.lock"
            if precreate_dir:
                lock_dir.mkdir(mode=0o700)
                lock_dir.chmod(0o700)
            if precreate_file:
                lock_file.touch(mode=0o600)
                lock_file.chmod(0o600)
            foreign_ino = lock_file.lstat().st_ino if precreate_file else -1
            shim_bin = root / "fchown-fail-shim"
            shim_bin.mkdir(mode=0o755)
            shim_bin.chmod(0o755)
            shim_py = shim_bin / "python3"
            shim_py.write_text(
                f"#!{sys.executable}\n"
                "import errno, os, sys\n"
                f"foreign_ino = {foreign_ino}\n"
                f"fail_name = {fail_name!r}\n"
                "real_fstat = os.fstat\n"
                "class _RootStat:\n"
                "    def __init__(self, st, gid):\n"
                "        self._st = st\n"
                "        self.st_uid = 0\n"
                "        self.st_gid = gid\n"
                "    def __getattr__(self, name):\n"
                "        return getattr(self._st, name)\n"
                "def _fstat(fd):\n"
                "    st = real_fstat(fd)\n"
                "    return _RootStat(st, 987 if st.st_ino == foreign_ino else 0)\n"
                "def _fchown(fd, uid, gid):\n"
                "    if os.path.basename(os.readlink(f'/proc/self/fd/{fd}')) == fail_name:\n"
                "        raise PermissionError(errno.EPERM, 'Operation not permitted')\n"
                "os.geteuid = lambda: 0\n"
                "os.getegid = lambda: 0\n"
                "os.fstat = _fstat\n"
                "os.fchown = _fchown\n"
                "src = sys.stdin.read()\n"
                "sys.argv = ['-', *sys.argv[3:]]\n"
                "exec(compile(src, '<pkglock>', 'exec'), {'__name__': '__main__'})\n",
                encoding="utf-8",
            )
            shim_py.chmod(0o755)

            res = self._run_bash(
                common_sh,
                root,
                f'export PATH="{shim_bin}:$PATH"\naf_open_package_lock "miniflux" 9\necho OPENED\n',
            )
            combined = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0, f"{fail_name}: {combined}")
            self.assertNotIn("OPENED", combined)
            self.assertNotIn("Traceback", combined)
            self.assertIn(needle, combined)
            self.assertLessEqual(len([ln for ln in combined.splitlines() if ln.strip()]), 2, combined)

    def test_mkdir_eacces_fails_closed_without_python_traceback(self) -> None:
        if os.geteuid() == 0:
            self.skipTest("chmod 0555 does not block mkdir when running as root")
        tmp, root = _make_sandbox_root()
        self.addCleanup(tmp.cleanup)
        common_sh = self._stage_common(root)

        run_dir = root / "run"
        run_dir.chmod(0o555)
        self.addCleanup(lambda: run_dir.chmod(0o755) if run_dir.exists() else None)

        res = self._run_bash(common_sh, root, 'af_open_package_lock "miniflux" 9')
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr
        self.assertNotIn("Traceback", combined)
        self.assertIn("Failed to create lock directory", combined)
        self.assertLessEqual(len([ln for ln in combined.splitlines() if ln.strip()]), 2)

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

    def test_install_and_remove_of_same_app_contend_on_same_lock_file(self) -> None:
        self.assertIsNotNone(shutil.which("flock"), "host flock binary required")
        tmp, root = _make_sandbox_root()
        self.addCleanup(tmp.cleanup)
        common_sh = self._stage_common(root)

        # Verify every install+remove pair that calls af_open_package_lock passes the exact same lock name.
        lock_call_re = re.compile(r'\baf_open_package_lock\s+"?([a-zA-Z0-9][a-zA-Z0-9_-]*)"?\s+([0-9]+)')
        install_locks: dict[str, tuple[str, str]] = {}
        remove_locks: dict[str, tuple[str, str]] = {}
        for kind, target in (("install", install_locks), ("remove", remove_locks)):
            prefix = f"{kind}package-"
            for script_path in sorted((ROOT / "packages/package" / kind).glob(f"{prefix}*")):
                text = script_path.read_text(encoding="utf-8")
                self.assertNotIn(
                    "/run/lock/aetherflow",
                    text,
                    f"{script_path.relative_to(ROOT)} still references /run/lock/aetherflow",
                )
                m = lock_call_re.search(text)
                if m:
                    app = script_path.name[len(prefix) :]
                    target[app] = (m.group(1), m.group(2))

        self.assertGreaterEqual(len(install_locks), 19)
        self.assertGreaterEqual(len(remove_locks), 9)
        for app, rem_spec in remove_locks.items():
            self.assertIn(app, install_locks, f"Remover {app} has no matching installer lock")
            self.assertEqual(
                install_locks[app],
                rem_spec,
                f"Install/remove lock mismatch for {app}: {install_locks[app]} vs {rem_spec}",
            )

        # End-to-end runtime contention: hold the lock created by af_open_package_lock for miniflux,
        # then invoke a rebased removepackage-miniflux and verify it immediately refuses to run.
        init_res = self._run_bash(common_sh, root, 'af_open_package_lock "miniflux" 9\nflock -n 9\n')
        self.assertEqual(init_res.returncode, 0, init_res.stdout + init_res.stderr)
        lock_file = root / "run/aetherflow/locks/aetherflow-miniflux.lock"
        self.assertTrue(lock_file.is_file())

        remover_src = (ROOT / "packages/package/remove/removepackage-miniflux").read_text(encoding="utf-8")
        remover_rebased = (
            remover_src.replace("/opt/AetherFlow/packages/common.sh", str(common_sh))
            .replace("require_root", ":")
            .replace("/var/log/aetherflow", str(root / "var/log/aetherflow"))
        )
        remover_script = root / "removepackage-miniflux"
        remover_script.write_text(remover_rebased, encoding="utf-8")
        remover_script.chmod(0o755)

        with lock_file.open("a+") as lfh:
            fcntl.flock(lfh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            try:
                rem_res = subprocess.run(
                    ["bash", str(remover_script)],
                    env=self._base_env(root),
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
            finally:
                fcntl.flock(lfh.fileno(), fcntl.LOCK_UN)

        self.assertNotEqual(rem_res.returncode, 0)
        self.assertIn("Another Miniflux operation is running.", rem_res.stdout + rem_res.stderr)

    def test_fd_hygiene_with_write_lock_and_custom_fd(self) -> None:
        self.assertIsNotNone(shutil.which("flock"), "host flock binary required")
        tmp, root = _make_sandbox_root()
        self.addCleanup(tmp.cleanup)
        common_sh = self._stage_common(root)

        helper = root / "slow-certbot-sync"
        helper.write_text("#!/bin/bash\nsleep 2\n", encoding="utf-8")
        helper.chmod(0o755)

        res = self._run_bash(
            common_sh,
            root,
            'af_open_package_lock "silo" 9\nflock -n 9\nwrite_lock "silo" 9>&-\n',
            AF_TEST_DISABLE_DETACHED_HELPERS="0",
            AF_CERTBOT_SYNC_BIN=str(helper),
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        lock_file = root / "run/aetherflow/locks/aetherflow-silo.lock"
        # Immediately acquirable while slow-certbot-sync is still alive.
        probe = subprocess.run(["flock", "-n", str(lock_file), "true"], capture_output=True, text=True, timeout=5)
        self.assertEqual(probe.returncode, 0, "Detached helper inherited lock FD 9")

        # Non-default caller-chosen fd (fd 11) also works cleanly.
        res_custom = self._run_bash(
            common_sh,
            root,
            'af_open_package_lock "silo" 11\nflock -n 11\nreadlink /proc/$$/fd/11\nexec 11>&-\n',
        )
        self.assertEqual(res_custom.returncode, 0, res_custom.stdout + res_custom.stderr)
        self.assertEqual(res_custom.stdout.strip(), str(lock_file))


if __name__ == "__main__":
    unittest.main()
