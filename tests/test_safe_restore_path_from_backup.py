"""Unit tests for fd-relative safe_restore_path_from_backup."""
import errno
import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions


HELPERS = (
    "safe_config_python",
    "validate_config_paths",
    "safe_restore_path_from_backup",
)


class SafeRestorePathFromBackupTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-safe-restore-", dir="/var/tmp")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        os.chmod(self.root, 0o755)
        self.backup_root = self.root / "backup"
        self.target_root = self.root / "var/lib/demoapp"
        self.victim_dir = self.root / "victim"
        for d in (self.backup_root, self.root / "var", self.root / "var/lib", self.target_root, self.victim_dir):
            d.mkdir(parents=True, exist_ok=True)
            os.chmod(d, 0o755)

    @staticmethod
    def _exec_bash_script(script, *args, env=None, timeout=30, prefix_cmd=None):
        fd, script_path = tempfile.mkstemp(prefix="af-sr-sh-", suffix=".sh", dir="/var/tmp")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                fh.write(script)
            cmd = [*(prefix_cmd or ()), "bash", script_path, *(str(a) for a in args)]
            return subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                timeout=timeout,
                env=env,
            )
        finally:
            try:
                os.unlink(script_path)
            except OSError:
                pass

    @staticmethod
    def _clean_test_env(base_env):
        env = dict(base_env)
        for key in (
            "AF_FIXTURE_ROOT",
            "AF_TEST_RESTORE_SWAP_STAGE_SYMLINK",
            "AF_TEST_RESTORE_SWAP_STAGE_AT",
            "AF_TEST_RESTORE_SWAP_PARENT_SYMLINK",
            "AF_TEST_RESTORE_BLOCK_SWAP_IN",
            "AF_TEST_RESTORE_STAGE_VERIFY_FAIL",
            "AF_TEST_RESTORE_STAGE_OPEN_FAIL",
            "AF_TEST_RESTORE_RACE_DEEP_PREVIOUS",
            "AF_TEST_COPY_SWAP_DIR_REL",
            "AF_TEST_COPY_SWAP_SYMLINK",
            "AF_TEST_RETAIN_SWAP_DIR_REL",
            "AF_TEST_RETAIN_SWAP_SYMLINK",
            "AF_TEST_RETAIN_SWAP_SIDE",
            "AF_TEST_RETAIN_BLOCK_REVERT",
            "AF_TEST_RETAIN_REVERT_FAIL",
            "AF_TEST_RENAME_ERROR_AFTER",
            "AF_TEST_RETAIN_SWAP_TARGET_BEFORE_REVERT",
            "AF_TEST_RESTORE_SIGNAL_AT",
            "AF_TEST_RESTORE_RAISE_AT",
            "AF_TEST_RESTORE_PAUSE_AT",
        ):
            env.pop(key, None)
        return env

    def _run_restore(self, backup_src, target_dst, extra_env=None, timeout=30):
        helper_src = common_functions(*HELPERS)
        script = (
            "set -euo pipefail\n"
            'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
            'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
            f"{helper_src}\n"
            'safe_restore_path_from_backup "$1" "$2"\n'
        )
        env = self._clean_test_env(os.environ)
        env["TEST_ROOT"] = str(self.root)
        if extra_env:
            for key, value in extra_env.items():
                if value is None:
                    env.pop(key, None)
                else:
                    env[key] = str(value)
        return self._exec_bash_script(script, backup_src, target_dst, env=env, timeout=timeout)

    def test_restore_regular_file_missing_and_preexisting_targets(self):
        backup_file = self.backup_root / "app.conf"
        backup_file.write_text("restored-v1\n")
        os.chmod(backup_file, 0o640)

        # 1. Missing target and missing nested parent dir
        nested_target = self.target_root / "nested/conf/app.conf"
        res = self._run_restore(backup_file, nested_target)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(nested_target.read_text(), "restored-v1\n")
        self.assertEqual(stat.S_IMODE(nested_target.lstat().st_mode), 0o640)
        self.assertEqual(list(nested_target.parent.glob("*.af-restore.*")), [])

        # 2. Pre-existing regular file is atomically replaced
        nested_target.write_text("corrupted-v2\n")
        res = self._run_restore(backup_file, nested_target)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(nested_target.read_text(), "restored-v1\n")

        # 3. Pre-existing symlink target is replaced without following to victim
        victim_file = self.victim_dir / "precious.conf"
        victim_file.write_text("do-not-overwrite\n")
        symlink_target = self.target_root / "link.conf"
        symlink_target.symlink_to(victim_file)
        res = self._run_restore(backup_file, symlink_target)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertFalse(symlink_target.is_symlink())
        self.assertEqual(symlink_target.read_text(), "restored-v1\n")
        self.assertEqual(victim_file.read_text(), "do-not-overwrite\n")

        # 4. Pre-existing directory replaced by regular file backup
        dir_target = self.target_root / "was-dir"
        dir_target.mkdir()
        (dir_target / "stale").write_text("old")
        res = self._run_restore(backup_file, dir_target)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertTrue(dir_target.is_file())
        self.assertEqual(dir_target.read_text(), "restored-v1\n")

    def test_restore_directory_preserves_tree_modes_symlinks_and_hardlinks(self):
        backup_dir = self.backup_root / "data"
        backup_dir.mkdir(mode=0o750)
        os.chmod(backup_dir, 0o750)
        sub_ro = backup_dir / "readonly-sub"
        sub_ro.mkdir()
        (sub_ro / "secret.txt").write_text("kept-v1\n")
        os.chmod(sub_ro / "secret.txt", 0o600)
        os.chmod(sub_ro, 0o500)
        self.addCleanup(lambda: os.chmod(sub_ro, 0o700) if sub_ro.exists() else None)

        (backup_dir / "hl-a").write_text("hardlinked-payload\n")
        os.link(backup_dir / "hl-a", backup_dir / "hl-b")
        (backup_dir / "rel-link").symlink_to("hl-a")
        (backup_dir / "broken-link").symlink_to("/nonexistent/target")

        target_dir = self.target_root / "data"
        # 1. Missing directory target
        res = self._run_restore(backup_dir, target_dir)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.addCleanup(
            lambda: os.chmod(target_dir / "readonly-sub", 0o700)
            if (target_dir / "readonly-sub").exists()
            else None
        )
        self.assertEqual(stat.S_IMODE(target_dir.lstat().st_mode), 0o750)
        self.assertEqual(stat.S_IMODE((target_dir / "readonly-sub").lstat().st_mode), 0o500)
        self.assertEqual((target_dir / "readonly-sub/secret.txt").read_text(), "kept-v1\n")
        self.assertEqual((target_dir / "hl-a").lstat().st_ino, (target_dir / "hl-b").lstat().st_ino)
        self.assertEqual(os.readlink(target_dir / "rel-link"), "hl-a")
        self.assertEqual(os.readlink(target_dir / "broken-link"), "/nonexistent/target")

        # 2. Pre-existing directory containing read-only subdir and symlink pointing to victim
        victim_file = self.victim_dir / "keep.txt"
        victim_file.write_text("untouched\n")
        os.chmod(target_dir / "readonly-sub", 0o700)
        (target_dir / "readonly-sub/secret.txt").write_text("corrupted-v2\n")
        os.chmod(target_dir / "readonly-sub", 0o500)
        (target_dir / "extra.txt").write_text("should-vanish\n")
        (target_dir / "escape-link").symlink_to(self.victim_dir)

        res = self._run_restore(backup_dir, target_dir)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual((target_dir / "readonly-sub/secret.txt").read_text(), "kept-v1\n")
        self.assertFalse((target_dir / "extra.txt").exists())
        self.assertFalse((target_dir / "escape-link").is_symlink())
        self.assertEqual(victim_file.read_text(), "untouched\n")
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])

    def test_restore_symlink_backup_and_missing_backup_removal(self):
        # 1. Symlink backup (including broken symlink) is restored as symlink
        backup_link = self.backup_root / "site-link"
        backup_link.symlink_to("/etc/apache2/sites-available/demo.conf")
        target_link = self.target_root / "active-site.conf"
        res = self._run_restore(backup_link, target_link)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertTrue(target_link.is_symlink())
        self.assertEqual(os.readlink(target_link), "/etc/apache2/sites-available/demo.conf")

        # 2. Missing backup removes file/symlink/directory without following symlinks
        victim_file = self.victim_dir / "victim.txt"
        victim_file.write_text("alive\n")
        target_sym = self.target_root / "rm-sym"
        target_sym.symlink_to(victim_file)
        res = self._run_restore(self.backup_root / "does-not-exist", target_sym)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertFalse(target_sym.is_symlink())
        self.assertEqual(victim_file.read_text(), "alive\n")

        target_dir = self.target_root / "rm-dir"
        target_dir.mkdir()
        (target_dir / "nested-sym").symlink_to(self.victim_dir)
        res = self._run_restore(self.backup_root / "does-not-exist", target_dir)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertFalse(target_dir.exists())
        self.assertEqual(victim_file.read_text(), "alive\n")

        # 3. Missing backup with already-missing target & parent succeeds
        res = self._run_restore(
            self.backup_root / "does-not-exist",
            self.target_root / "no-such-parent/no-such-file",
        )
        self.assertEqual(res.returncode, 0, res.stderr)

    def test_refuses_unsafe_targets_and_symlinked_ancestors(self):
        backup_file = self.backup_root / "safe.conf"
        backup_file.write_text("data\n")

        sym_parent = self.root / "var/lib/demoapp-link"
        sym_parent.symlink_to(self.target_root)

        for bad_target in (
            "relative/path",
            str(self.target_root / "../escape"),
            "/var/lib",
            "/etc",
            str(sym_parent / "file.conf"),
        ):
            with self.subTest(bad_target=bad_target):
                res = self._run_restore(backup_file, bad_target)
                self.assertNotEqual(res.returncode, 0, f"Expected refusal for {bad_target}")

    def test_mid_operation_staging_symlink_swap_cannot_redirect_restore(self):
        """Deterministic seam proves swapping stage_name -> symlink never redirects moves or cleanup."""
        victim_sentinel = self.victim_dir / "sentinel.txt"
        victim_sentinel.write_text("victim-intact\n")
        # Make victim_dir read-only (0555) so ANY write/create through the planted symlink
        # fails immediately (catches mutation M3), and verify mtime stays unchanged.
        os.chmod(self.victim_dir, 0o555)
        self.addCleanup(lambda: os.chmod(self.victim_dir, 0o755) if self.victim_dir.exists() else None)
        victim_mtime_before = self.victim_dir.lstat().st_mtime_ns

        # Case 1: Regular file restore, stage dir swapped for symlink right after mkdir (before copy & rename)
        backup_file = self.backup_root / "db.sqlite"
        backup_file.write_text("good-db-v1\n")
        target_file = self.target_root / "db.sqlite"
        target_file.write_text("bad-db-v2\n")

        res = self._run_restore(
            backup_file,
            target_file,
            extra_env={
                "AF_TEST_RESTORE_SWAP_STAGE_SYMLINK": str(self.victim_dir),
                "AF_TEST_RESTORE_SWAP_STAGE_AT": "after_mkdir",
            },
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(target_file.read_text(), "good-db-v1\n")
        self.assertEqual(victim_sentinel.read_text(), "victim-intact\n")
        self.assertEqual(sorted(p.name for p in self.victim_dir.iterdir()), ["sentinel.txt"])
        self.assertEqual(self.victim_dir.lstat().st_mtime_ns, victim_mtime_before)
        self.assertIn("refused to follow replacement", res.stderr)

        # Case 2: Directory restore, stage dir swapped after copy (before previous/restored renames)
        backup_dir = self.backup_root / "app-state"
        backup_dir.mkdir()
        (backup_dir / "state.json").write_text('{"v": 1}\n')
        target_dir = self.target_root / "app-state"
        target_dir.mkdir()
        (target_dir / "state.json").write_text('{"v": 2}\n')

        for swap_at in ("after_copy", "after_previous"):
            with self.subTest(swap_at=swap_at):
                (target_dir / "state.json").write_text('{"v": 2}\n')
                res = self._run_restore(
                    backup_dir,
                    target_dir,
                    extra_env={
                        "AF_TEST_RESTORE_SWAP_STAGE_SYMLINK": str(self.victim_dir),
                        "AF_TEST_RESTORE_SWAP_STAGE_AT": swap_at,
                    },
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual((target_dir / "state.json").read_text(), '{"v": 1}\n')
                self.assertEqual(victim_sentinel.read_text(), "victim-intact\n")
                self.assertEqual(sorted(p.name for p in self.victim_dir.iterdir()), ["sentinel.txt"])
                self.assertEqual(self.victim_dir.lstat().st_mtime_ns, victim_mtime_before)
                self.assertIn("refused to follow replacement", res.stderr)

        # Case 3: Missing-backup directory deletion, stage dir swapped right after mkdir
        del_dir = self.target_root / "to-delete"
        del_dir.mkdir()
        (del_dir / "junk").write_text("remove-me\n")
        res = self._run_restore(
            self.backup_root / "missing-backup",
            del_dir,
            extra_env={
                "AF_TEST_RESTORE_SWAP_STAGE_SYMLINK": str(self.victim_dir),
                "AF_TEST_RESTORE_SWAP_STAGE_AT": "after_mkdir",
            },
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertFalse(del_dir.exists())
        self.assertEqual(victim_sentinel.read_text(), "victim-intact\n")
        self.assertEqual(sorted(p.name for p in self.victim_dir.iterdir()), ["sentinel.txt"])
        self.assertEqual(self.victim_dir.lstat().st_mtime_ns, victim_mtime_before)
        self.assertIn("refused to follow replacement", res.stderr)

    def test_parent_swapped_for_symlink_after_validate_caught_by_nofollow(self):
        """Swapping parent dir to symlink after validate_config_paths is rejected
        by open_parent_nofollow (O_NOFOLLOW) with a clean [ERROR] line and no traceback."""
        victim_sentinel = self.victim_dir / "keep.txt"
        victim_sentinel.write_text("untouched\n")
        backup_file = self.backup_root / "cfg.yml"
        backup_file.write_text("restored\n")
        sub_parent = self.target_root / "raced-parent"
        sub_parent.mkdir(mode=0o755)
        os.chmod(sub_parent, 0o755)
        target = sub_parent / "cfg.yml"
        target.write_text("old\n")

        res = self._run_restore(
            backup_file,
            target,
            extra_env={"AF_TEST_RESTORE_SWAP_PARENT_SYMLINK": str(self.victim_dir)},
        )
        self.assertNotEqual(res.returncode, 0, "Expected ELOOP refusal when parent is swapped to symlink")
        self.assertIn("[ERROR]", res.stderr)
        self.assertNotIn("Traceback (most recent call last)", res.stderr)
        self.assertFalse((self.victim_dir / "cfg.yml").exists())
        self.assertEqual(victim_sentinel.read_text(), "untouched\n")

    def test_restore_under_setgid_2775_parent_succeeds_without_leftovers(self):
        """Restoring file, directory, and missing-backup delete inside a 2775 setgid parent
        succeeds cleanly and leaves no .af-restore.* stage directories behind."""
        sgid_parent = self.target_root / "setgid-parent"
        sgid_parent.mkdir()
        os.chmod(sgid_parent, 0o2775)
        self.assertTrue(bool(sgid_parent.lstat().st_mode & stat.S_ISGID))

        # 1. File restore
        b_file = self.backup_root / "sgid.conf"
        b_file.write_text("sgid-v1\n")
        os.chmod(b_file, 0o640)
        t_file = sgid_parent / "sgid.conf"
        t_file.write_text("sgid-v2\n")
        res = self._run_restore(b_file, t_file)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(t_file.read_text(), "sgid-v1\n")
        self.assertEqual(stat.S_IMODE(t_file.lstat().st_mode), 0o640)
        self.assertEqual(list(sgid_parent.glob("*.af-restore.*")), [])

        # 2. Directory restore
        b_dir = self.backup_root / "sgid-dir"
        b_dir.mkdir()
        (b_dir / "item.txt").write_text("dir-v1\n")
        t_dir = sgid_parent / "sgid-dir"
        t_dir.mkdir()
        (t_dir / "item.txt").write_text("dir-v2\n")
        res = self._run_restore(b_dir, t_dir)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual((t_dir / "item.txt").read_text(), "dir-v1\n")
        self.assertEqual(list(sgid_parent.glob("*.af-restore.*")), [])

        # 3. Missing-backup directory deletion
        res = self._run_restore(self.backup_root / "absent-backup", t_dir)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertFalse(t_dir.exists())
        self.assertEqual(list(sgid_parent.glob("*.af-restore.*")), [])

    def test_sparse_file_stays_sparse_on_restore(self):
        """64 MiB sparse file stays sparse (not inflated) across restore."""
        sparse_size = 64 * 1024 * 1024
        b_sparse = self.backup_root / "sparse.img"
        with open(b_sparse, "wb") as fh:
            fh.write(b"HEAD_MARKER")
            fh.seek(sparse_size - 11)
            fh.write(b"TAIL_MARKER")
        src_allocated = b_sparse.lstat().st_blocks * 512
        if src_allocated > 4 * 1024 * 1024:
            self.skipTest("Filesystem does not support sparse files")

        t_sparse = self.target_root / "sparse.img"
        res = self._run_restore(b_sparse, t_sparse)
        self.assertEqual(res.returncode, 0, res.stderr)
        st = t_sparse.lstat()
        self.assertEqual(st.st_size, sparse_size)
        self.assertLess(st.st_blocks * 512, 1024 * 1024, "Restored sparse file was inflated")
        with open(t_sparse, "rb") as fh:
            self.assertEqual(fh.read(11), b"HEAD_MARKER")
            fh.seek(sparse_size - 11)
            self.assertEqual(fh.read(11), b"TAIL_MARKER")

    def test_xattrs_preserved_on_restore(self):
        """user.* xattrs on regular files and directories are preserved across restore."""
        if not hasattr(os, "setxattr"):
            self.skipTest("Platform lacks os.setxattr")
        b_dir = self.backup_root / "xattr-dir"
        b_dir.mkdir()
        b_file = b_dir / "payload.bin"
        b_file.write_text("xattr-body\n")
        try:
            os.setxattr(b_file, "user.af_test", b"file-val")
            os.setxattr(b_dir, "user.af_dir_test", b"dir-val")
        except OSError as exc:
            self.skipTest(f"Filesystem does not support user.* xattrs: {exc}")

        t_dir = self.target_root / "xattr-dir"
        res = self._run_restore(b_dir, t_dir)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(os.getxattr(t_dir / "payload.bin", "user.af_test"), b"file-val")
        self.assertEqual(os.getxattr(t_dir, "user.af_dir_test"), b"dir-val")

    def test_device_node_skipped_with_warning_as_non_root(self):
        """Device nodes do not abort restore as non-root; skipped with a clear warning."""
        if not os.path.exists("/dev/null"):
            self.skipTest("/dev/null not available")
        t_dev = self.target_root / "devnull-copy"
        res = self._run_restore("/dev/null", t_dev)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("Skipping device node", res.stderr)
        self.assertNotIn("Traceback", res.stderr)
        self.assertFalse(t_dev.exists())

    def test_root_uid_restore_via_user_namespace(self):
        """Exercise euid==0 fchown/fchmod/setuid/setgid/FIFO/symlink path under unshare -r."""
        probe = subprocess.run(["unshare", "-r", "id", "-u"], capture_output=True, text=True)
        if probe.returncode != 0 or probe.stdout.strip() != "0":
            self.skipTest("unshare -r not permitted on this host")

        b_dir = self.backup_root / "root-tree"
        b_dir.mkdir()
        suid_bin = b_dir / "helper"
        suid_bin.write_text("#!/bin/sh\n")
        os.chmod(suid_bin, 0o4755)
        sgid_sub = b_dir / "sub"
        sgid_sub.mkdir()
        os.chmod(sgid_sub, 0o2750)
        os.mkfifo(b_dir / "pipe", 0o620)
        (b_dir / "link").symlink_to("helper")

        t_dir = self.target_root / "root-tree"
        helper_src = common_functions(*HELPERS)
        script = (
            "set -euo pipefail\n"
            'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
            'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
            f"{helper_src}\n"
            'safe_restore_path_from_backup "$1" "$2"\n'
        )
        env = dict(
            os.environ,
            TEST_ROOT=str(self.root),
            AF_TEST_RESTORE_SWAP_STAGE_SYMLINK=str(self.victim_dir),
            AF_TEST_RESTORE_SWAP_STAGE_AT="after_mkdir",
        )
        res = self._exec_bash_script(
            script, b_dir, t_dir, env=env, timeout=15, prefix_cmd=["unshare", "-r"]
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(stat.S_IMODE((t_dir / "helper").lstat().st_mode), 0o4755)
        self.assertEqual(stat.S_IMODE((t_dir / "sub").lstat().st_mode), 0o2750)
        self.assertTrue(stat.S_ISFIFO((t_dir / "pipe").lstat().st_mode))
        self.assertEqual(stat.S_IMODE((t_dir / "pipe").lstat().st_mode), 0o620)
        self.assertTrue((t_dir / "link").is_symlink())
        # Test seam must stay inert as euid 0.
        self.assertNotIn("refused to follow replacement", res.stderr)
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])

    def test_swap_seam_is_inert_without_fixture_root(self):
        backup_file = self.backup_root / "plain.txt"
        backup_file.write_text("ok\n")
        target_file = self.target_root / "plain.txt"
        res = self._run_restore(
            backup_file,
            target_file,
            extra_env={
                "TEST_ROOT": None,
                "AF_FIXTURE_ROOT": None,
                "AF_TEST_RESTORE_SWAP_STAGE_SYMLINK": str(self.victim_dir),
                "AF_TEST_RESTORE_SWAP_STAGE_AT": "after_mkdir",
                "AF_TEST_RESTORE_STAGE_VERIFY_FAIL": "1",
                "AF_TEST_RESTORE_STAGE_OPEN_FAIL": "1",
                "AF_TEST_RESTORE_RACE_DEEP_PREVIOUS": "1",
                "AF_TEST_COPY_SWAP_DIR_REL": "data",
                "AF_TEST_COPY_SWAP_SYMLINK": str(self.victim_dir),
                "AF_TEST_RETAIN_SWAP_DIR_REL": "data",
                "AF_TEST_RETAIN_SWAP_SYMLINK": str(self.victim_dir),
                "AF_TEST_RETAIN_BLOCK_REVERT": "1",
                "AF_TEST_RETAIN_REVERT_FAIL": "cache",
                "AF_TEST_RENAME_ERROR_AFTER": "plain.txt:EIO:src",
                "AF_TEST_RETAIN_SWAP_TARGET_BEFORE_REVERT": "1",
                "AF_TEST_RESTORE_SIGNAL_AT": "after_previous:KILL",
                "AF_TEST_RESTORE_RAISE_AT": "after_previous",
                "AF_TEST_RESTORE_PAUSE_AT": f"after_previous:{self.root / 'never.ready'}:5000",
            },
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(target_file.read_text(), "ok\n")
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])
        self.assertNotIn("refused to follow replacement", res.stderr)

        # Kills S12: TEST_ROOT pointing to an unrelated fixture (in_fixture == False) must keep
        # AF_TEST_RESTORE_BLOCK_SWAP_IN, STAGE_VERIFY_FAIL, STAGE_OPEN_FAIL, and RACE_DEEP_PREVIOUS inert.
        unrelated_fixture = Path(tempfile.mkdtemp(prefix="af-unrelated-fix-", dir="/var/tmp"))
        self.addCleanup(shutil.rmtree, unrelated_fixture, True)
        b_dir = self.backup_root / "inert-dir"
        b_dir.mkdir()
        (b_dir / "data.txt").write_text("restored-ok\n")
        t_dir = self.target_root / "inert-dir"
        t_dir.mkdir()
        (t_dir / "data.txt").write_text("old-live\n")
        res_out = self._run_restore(
            b_dir,
            t_dir,
            extra_env={
                "TEST_ROOT": str(unrelated_fixture),
                "AF_FIXTURE_ROOT": None,
                "AF_TEST_RESTORE_BLOCK_SWAP_IN": "1",
                "AF_TEST_RESTORE_STAGE_VERIFY_FAIL": "1",
                "AF_TEST_RESTORE_STAGE_OPEN_FAIL": "1",
                "AF_TEST_RESTORE_RACE_DEEP_PREVIOUS": "1",
                "AF_TEST_COPY_SWAP_DIR_REL": "data",
                "AF_TEST_COPY_SWAP_SYMLINK": str(self.victim_dir),
                "AF_TEST_RETAIN_SWAP_DIR_REL": "data",
                "AF_TEST_RETAIN_SWAP_SYMLINK": str(self.victim_dir),
                "AF_TEST_RETAIN_BLOCK_REVERT": "1",
                "AF_TEST_RETAIN_REVERT_FAIL": "cache",
                "AF_TEST_RENAME_ERROR_AFTER": "previous:EIO:src",
                "AF_TEST_RETAIN_SWAP_TARGET_BEFORE_REVERT": "1",
                "AF_TEST_RESTORE_SIGNAL_AT": "after_previous:KILL",
                "AF_TEST_RESTORE_RAISE_AT": "after_previous",
                "AF_TEST_RESTORE_PAUSE_AT": f"after_previous:{self.root / 'never2.ready'}:5000",
            },
        )
        self.assertEqual(res_out.returncode, 0, res_out.stderr)
        self.assertEqual((t_dir / "data.txt").read_text(), "restored-ok\n")
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])

    def test_copy_reg_sparse_fallback_and_unexpected_eof(self):
        """copy_file_range returning 0 falls back to pread/pwrite; short pread raises EIO."""
        import errno as errno_mod
        import hashlib
        import re

        src_text = (Path(__file__).resolve().parent.parent / "packages/lib/state_restore.sh").read_text()
        m = re.search(r"^def copy_reg_sparse\(.*?(?=^def )", src_text, re.S | re.M)
        self.assertIsNotNone(m, "copy_reg_sparse definition not found in state_restore.sh")
        ns = {"os": os, "errno": errno_mod}
        exec(m.group(0), ns)
        crs = ns["copy_reg_sparse"]
        real_cfr = getattr(os, "copy_file_range", None)

        src = self.root / "rand.bin"
        src.write_bytes(os.urandom(3 * 1024 * 1024 + 12345))
        src_md5 = hashlib.md5(src.read_bytes()).hexdigest()

        def run_case(label, size=None, cfr=None, noseek=False):
            dst = self.root / f"rand.{label}.bin"
            saved_seek = {}
            if cfr is not None:
                os.copy_file_range = cfr
            if noseek:
                for k in ("SEEK_DATA", "SEEK_HOLE"):
                    if hasattr(os, k):
                        saved_seek[k] = getattr(os, k)
                        delattr(os, k)
            try:
                sfd = os.open(src, os.O_RDONLY)
                dfd = os.open(dst, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
                try:
                    crs(sfd, dfd, os.fstat(sfd).st_size if size is None else size)
                    return "ok", hashlib.md5(dst.read_bytes()).hexdigest() == src_md5
                except OSError as exc:
                    return exc.errno, False
                finally:
                    os.close(sfd)
                    os.close(dfd)
            finally:
                if real_cfr is not None:
                    os.copy_file_range = real_cfr
                for k, v in saved_seek.items():
                    setattr(os, k, v)

        calls = {"n": 0}

        def cfr_zero(*_a, **_k):
            return 0

        def cfr_zero_after_first(*a, **k):
            calls["n"] += 1
            if calls["n"] == 1 and real_cfr is not None:
                return real_cfr(*a, **k)
            return 0

        self.assertEqual(run_case("real"), ("ok", True))
        self.assertEqual(run_case("cfr_always_0", cfr=cfr_zero), ("ok", True))
        self.assertEqual(run_case("cfr_0_after_first", cfr=cfr_zero_after_first), ("ok", True))
        self.assertEqual(run_case("cfr_always_0_noseek", cfr=cfr_zero, noseek=True), ("ok", True))
        # Claimed size > real size on dense fallback must raise EIO rather than zero-padding (S11).
        err_code, _ = run_case(
            "shrunk_noseek",
            size=src.stat().st_size + 70000,
            cfr=cfr_zero,
            noseek=True,
        )
        self.assertEqual(err_code, errno_mod.EIO)

    def test_capabilities_preserved_after_fchown_via_user_namespace(self):
        """security.capability xattrs survive fchown and 4755 stays set under unshare -r."""
        if not hasattr(os, "getxattr"):
            self.skipTest("Platform lacks os.getxattr")
        probe = subprocess.run(["unshare", "-r", "id", "-u"], capture_output=True, text=True)
        if probe.returncode != 0 or probe.stdout.strip() != "0":
            self.skipTest("unshare -r not permitted on this host")
        setcap = shutil.which("setcap")
        if not setcap:
            for candidate in ("/usr/sbin/setcap", "/sbin/setcap"):
                if os.path.exists(candidate):
                    setcap = candidate
                    break
        if not setcap:
            self.skipTest("setcap not installed on this host")

        b_dir = self.backup_root / "cap-tree"
        b_dir.mkdir()
        capbin = b_dir / "capbin"
        capbin.write_bytes(b"#!/bin/sh\necho cap\n")
        os.chmod(capbin, 0o755)
        suidcap = b_dir / "suidcap"
        suidcap.write_bytes(b"#!/bin/sh\necho suidcap\n")
        os.chmod(suidcap, 0o4755)
        t_dir = self.target_root / "cap-tree"

        helper_src = common_functions(*HELPERS)
        script = (
            "set -euo pipefail\n"
            'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
            'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
            '"$1" cap_net_bind_service+ep "$2/capbin"\n'
            '"$1" cap_net_raw+ep "$2/suidcap"\n'
            f"{helper_src}\n"
            'safe_restore_path_from_backup "$2" "$3"\n'
        )
        res = self._exec_bash_script(
            script,
            setcap,
            b_dir,
            t_dir,
            env=dict(os.environ, TEST_ROOT=str(self.root)),
            timeout=15,
            prefix_cmd=["unshare", "-r"],
        )
        if res.returncode != 0 and ("Operation not permitted" in res.stderr or "Failed to set capabilities" in res.stderr):
            self.skipTest(f"setcap in user namespace not supported: {res.stderr.strip()}")
        self.assertEqual(res.returncode, 0, res.stderr)

        expected_cap = os.getxattr(capbin, "security.capability")
        expected_suid_cap = os.getxattr(suidcap, "security.capability")
        self.assertTrue(expected_cap)
        self.assertTrue(expected_suid_cap)
        self.assertEqual(os.getxattr(t_dir / "capbin", "security.capability"), expected_cap)
        self.assertEqual(os.getxattr(t_dir / "suidcap", "security.capability"), expected_suid_cap)
        self.assertEqual(stat.S_IMODE((t_dir / "capbin").lstat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((t_dir / "suidcap").lstat().st_mode), 0o4755)

    def test_posix_acls_preserved_on_restore(self):
        """POSIX access and default ACLs round-trip on files and directories."""
        if not hasattr(os, "getxattr"):
            self.skipTest("Platform lacks os.getxattr")
        setfacl = shutil.which("setfacl")
        if not setfacl:
            self.skipTest("setfacl not installed on this host")

        b_dir = self.backup_root / "acl-tree"
        b_dir.mkdir()
        b_file = b_dir / "data.txt"
        b_file.write_text("acl-payload\n")
        for args in (
            [setfacl, "-m", "u:65534:rw", str(b_file)],
            [setfacl, "-m", "u:65534:rx", str(b_dir)],
            [setfacl, "-d", "-m", "u:65534:rx", str(b_dir)],
        ):
            r = subprocess.run(args, capture_output=True, text=True)
            if r.returncode != 0:
                self.skipTest(f"Filesystem does not support POSIX ACLs: {r.stderr.strip()}")

        t_dir = self.target_root / "acl-tree"
        res = self._run_restore(b_dir, t_dir)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(
            os.getxattr(t_dir / "data.txt", "system.posix_acl_access"),
            os.getxattr(b_file, "system.posix_acl_access"),
        )
        self.assertEqual(
            os.getxattr(t_dir, "system.posix_acl_access"),
            os.getxattr(b_dir, "system.posix_acl_access"),
        )
        self.assertEqual(
            os.getxattr(t_dir, "system.posix_acl_default"),
            os.getxattr(b_dir, "system.posix_acl_default"),
        )

    def test_double_failure_preserves_previous_and_warns(self):
        """When swap-in and move-back both fail, <stage>/previous survives and is named."""
        b_dir = self.backup_root / "app-data"
        b_dir.mkdir()
        (b_dir / "state.db").write_text("BACKUP_V1\n")

        t_dir = self.target_root / "app-data"
        t_dir.mkdir()
        (t_dir / "live.txt").write_text("PRECIOUS_LIVE_DATA\n")

        res = self._run_restore(
            b_dir,
            t_dir,
            extra_env={"AF_TEST_RESTORE_BLOCK_SWAP_IN": "1"},
        )
        self.assertNotEqual(res.returncode, 0, "double rename failure must fail non-zero")
        marker = "Live data retained for manual recovery in "
        self.assertIn(marker, res.stderr)
        preserved_raw = res.stderr.split(marker, 1)[1].split(";", 1)[0].strip()
        preserved = Path(preserved_raw)
        self.assertTrue(
            preserved.is_dir(),
            f"Preserved previous tree must survive double failure (S6): {preserved}",
        )
        self.assertEqual((preserved / "live.txt").read_text(), "PRECIOUS_LIVE_DATA\n")
        self.assertFalse((preserved.parent / "restored").exists())

    def test_stage_verification_failure_removes_stage_dir(self):
        """When stage-dir verification fails, the created stage dir is removed cleanly."""
        b_file = self.backup_root / "cfg.ini"
        b_file.write_text("k=v\n")
        t_file = self.target_root / "cfg.ini"

        res = self._run_restore(
            b_file,
            t_file,
            extra_env={"AF_TEST_RESTORE_STAGE_VERIFY_FAIL": "1"},
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("[ERROR]", res.stderr)
        self.assertNotIn("Traceback", res.stderr)
        self.assertEqual(
            list(self.target_root.glob("*.af-restore.*")),
            [],
            "Stage directory leaked after verification failure (S8)",
        )

    @staticmethod
    def _build_deep_chain(base_dir: Path, name: str, nested_d: int, leaf_bytes=None):
        assert nested_d <= 5000, f"Refusing to build runaway test fixture of depth {nested_d}"
        dir_flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_CLOEXEC", 0)
        base_fd = os.open(base_dir, dir_flags)
        try:
            os.mkdir(name, 0o755, dir_fd=base_fd)
            cur = os.open(name, dir_flags, dir_fd=base_fd)
            for _ in range(nested_d):
                os.mkdir("d", 0o755, dir_fd=cur)
                nxt = os.open("d", dir_flags, dir_fd=cur)
                os.close(cur)
                cur = nxt
            if leaf_bytes is not None:
                fd = os.open(
                    "leaf.txt",
                    os.O_WRONLY | os.O_CREAT | os.O_TRUNC | getattr(os, "O_CLOEXEC", 0),
                    0o644,
                    dir_fd=cur,
                )
                try:
                    os.write(fd, leaf_bytes)
                finally:
                    os.close(fd)
            os.close(cur)
        finally:
            os.close(base_fd)

    @staticmethod
    def _read_deep_leaf(base_dir: Path, name: str, nested_d: int):
        dir_flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0)
        try:
            base_fd = os.open(base_dir, dir_flags)
        except OSError:
            return None
        try:
            cur = os.open(name, dir_flags, dir_fd=base_fd)
            try:
                for _ in range(nested_d):
                    nxt = os.open("d", dir_flags, dir_fd=cur)
                    os.close(cur)
                    cur = nxt
                fd = os.open("leaf.txt", os.O_RDONLY | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0), dir_fd=cur)
                try:
                    return os.read(fd, 1024)
                finally:
                    os.close(fd)
            finally:
                os.close(cur)
        except OSError:
            return None
        finally:
            os.close(base_fd)

    @staticmethod
    def _remove_tree_fd(path: Path):
        if not path.exists() and not path.is_symlink():
            return
        resolved = str(path)
        assert resolved.startswith("/var/tmp/af-safe-restore-"), f"Refusing rm outside /var/tmp fixture: {resolved}"
        subprocess.run(["rm", "-rf", "--one-file-system", "--", resolved], check=False)

    def test_deep_directory_chain_boundary_at_max_and_max_plus_one(self):
        """Depth MAX (4096) + leaf file passes; MAX+1 (4097) refuses cleanly."""
        max_depth = 4096
        b_dir = self.backup_root / "shallow-backup"
        b_dir.mkdir()
        (b_dir / "file.txt").write_text("BACKUP\n")

        # 1. Exact MAX depth (deep at depth 1 + 4095 `d` dirs -> depth 4096) + leaf.txt inside:
        #    restore succeeds and cleans up previous tree with zero stage leftovers.
        t_ok = self.target_root / "deep-live-max"
        t_ok.mkdir()
        (t_ok / "live.txt").write_text("OLD_LIVE\n")
        self._build_deep_chain(t_ok, "deep", max_depth - 1, leaf_bytes=b"LEAF_AT_MAX")
        self.addCleanup(self._remove_tree_fd, t_ok)

        res_ok = self._run_restore(b_dir, t_ok)
        self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
        self.assertEqual((t_ok / "file.txt").read_text(), "BACKUP\n")
        self.assertFalse((t_ok / "live.txt").exists())
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])

        # 2. MAX + 1 (deep at depth 1 + 4096 `d` dirs -> depth 4097):
        #    refused before swap-in with clipped actionable error, live data untouched.
        t_over = self.target_root / "deep-live-over"
        t_over.mkdir()
        (t_over / "live.txt").write_text("KEEP_LIVE\n")
        self._build_deep_chain(t_over, "deep", max_depth, leaf_bytes=b"LEAF_OVER")
        self.addCleanup(self._remove_tree_fd, t_over)

        res = self._run_restore(b_dir, t_over)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn(f"maximum depth ({max_depth})", res.stderr)
        self.assertIn("…", res.stderr)
        self.assertIn("no files were changed", res.stderr)
        self.assertIn("remove or flatten", res.stderr)
        self.assertNotIn("RecursionError", res.stderr)
        self.assertNotIn("Traceback", res.stderr)
        self.assertEqual((t_over / "live.txt").read_text(), "KEEP_LIVE\n")
        self.assertEqual(self._read_deep_leaf(t_over, "deep", max_depth), b"LEAF_OVER")
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])

    def test_missing_backup_deep_live_boundary_and_refusal(self):
        """missing-backup removal allows depth MAX+leaf and refuses MAX+1 before swap."""
        max_depth = 4096
        missing_backup = self.backup_root / "does-not-exist"

        # 1. Depth MAX + leaf file: removed cleanly with zero stage leftovers.
        t_ok = self.target_root / "absent-max"
        t_ok.mkdir()
        self._build_deep_chain(t_ok, "deep", max_depth - 1, leaf_bytes=b"DEL_OK")
        self.addCleanup(self._remove_tree_fd, t_ok)

        res_ok = self._run_restore(missing_backup, t_ok)
        self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
        self.assertFalse(t_ok.exists())
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])

        # 2. Depth MAX + 1: refused before moving target aside; target stays intact, no stage dir.
        t_over = self.target_root / "absent-over"
        t_over.mkdir()
        (t_over / "keep.bin").write_text("STILL_HERE\n")
        self._build_deep_chain(t_over, "deep", max_depth, leaf_bytes=b"KEEP_OVER")
        self.addCleanup(self._remove_tree_fd, t_over)

        res = self._run_restore(missing_backup, t_over)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn(f"maximum depth ({max_depth})", res.stderr)
        self.assertIn("no files were changed", res.stderr)
        self.assertTrue(t_over.is_dir(), "refused missing-backup target must remain on disk (P1)")
        self.assertEqual((t_over / "keep.bin").read_text(), "STILL_HERE\n")
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])

    def test_deep_backup_source_boundary_and_refusal(self):
        """Deep backup at depth MAX+leaf restores cleanly; MAX+1 refuses before swap."""
        max_depth = 4096

        # 1. Backup at exact depth MAX + leaf.txt: restores cleanly past PATH_MAX.
        b_ok = self.backup_root / "deep-backup-max"
        b_ok.mkdir()
        (b_ok / "file.txt").write_text("BACKUP_MAX\n")
        self._build_deep_chain(b_ok, "deep", max_depth - 1, leaf_bytes=b"BACKUP_LEAF")
        self.addCleanup(self._remove_tree_fd, b_ok)

        t_ok = self.target_root / "shallow-live-for-max"
        t_ok.mkdir()
        (t_ok / "live.txt").write_text("OLD\n")
        self.addCleanup(self._remove_tree_fd, t_ok)

        res_ok = self._run_restore(b_ok, t_ok)
        self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
        self.assertEqual((t_ok / "file.txt").read_text(), "BACKUP_MAX\n")
        self.assertEqual(self._read_deep_leaf(t_ok, "deep", max_depth - 1), b"BACKUP_LEAF")
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])

        # 2. Backup at depth MAX + 1: refused before swap; live target untouched; partial stage cleaned.
        b_over = self.backup_root / "deep-backup-over"
        b_over.mkdir()
        self._build_deep_chain(b_over, "deep", max_depth, leaf_bytes=b"TOO_DEEP")
        self.addCleanup(self._remove_tree_fd, b_over)

        t_over = self.target_root / "shallow-live-for-over"
        t_over.mkdir()
        (t_over / "live.txt").write_text("KEEP_SHALLOW\n")

        res = self._run_restore(b_over, t_over)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn(f"maximum depth ({max_depth})", res.stderr)
        self.assertIn("no files were changed", res.stderr)
        self.assertNotIn("RecursionError", res.stderr)
        self.assertEqual((t_over / "live.txt").read_text(), "KEEP_SHALLOW\n")
        self.assertEqual(list(self.target_root.glob("*.af-restore.*")), [])

    def test_rmtree_at_direct_depth_cap(self):
        """Extracted shell rmtree_at refuses depth > MAX_RESTORE_WALK_DEPTH."""
        import contextlib as contextlib_mod
        import errno as errno_mod
        import re
        import resource

        soft_nofile, hard_nofile = resource.getrlimit(resource.RLIMIT_NOFILE)
        needed_nofile = 4200
        if soft_nofile != resource.RLIM_INFINITY and soft_nofile < needed_nofile:
            if hard_nofile != resource.RLIM_INFINITY and hard_nofile < needed_nofile:
                self.skipTest(f"RLIMIT_NOFILE hard limit ({hard_nofile}) below {needed_nofile}")
            target_soft = hard_nofile if hard_nofile != resource.RLIM_INFINITY else needed_nofile
            resource.setrlimit(resource.RLIMIT_NOFILE, (target_soft, hard_nofile))
            self.addCleanup(resource.setrlimit, resource.RLIMIT_NOFILE, (soft_nofile, hard_nofile))

        src_text = (Path(__file__).resolve().parent.parent / "packages/lib/state_restore.sh").read_text()
        m_cap = re.search(r"^MAX_RESTORE_WALK_DEPTH\s*=\s*(\d+)", src_text, re.M)
        self.assertIsNotNone(m_cap)
        self.assertEqual(int(m_cap.group(1)), 4096)
        m_fmt = re.search(r"^def format_depth_path\(.*?(?=^def )", src_text, re.S | re.M)
        m_rm = re.search(r"^def rmtree_at\(.*?(?=^def )", src_text, re.S | re.M)
        self.assertIsNotNone(m_fmt)
        self.assertIsNotNone(m_rm)
        max_depth = 4096
        ns = {
            "os": os,
            "errno": errno_mod,
            "stat": stat,
            "contextlib": contextlib_mod,
            "MAX_RESTORE_WALK_DEPTH": max_depth,
            "DIR_FLAGS": os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0),
        }
        exec(m_fmt.group(0), ns)
        exec(m_rm.group(0), ns)
        rmtree_at = ns["rmtree_at"]

        victim = self.root / "direct-rm-over"
        victim.mkdir()
        self._build_deep_chain(victim, "deep", max_depth, leaf_bytes=b"KEEP")
        self.addCleanup(self._remove_tree_fd, victim)

        old_limit = sys.getrecursionlimit()
        sys.setrecursionlimit(max(old_limit, max_depth * 2 + 100))
        self.addCleanup(sys.setrecursionlimit, old_limit)

        parent_fd = os.open(self.root, os.O_RDONLY | os.O_DIRECTORY | getattr(os, "O_CLOEXEC", 0))
        try:
            with self.assertRaises(OSError) as ctx:
                rmtree_at(parent_fd, "direct-rm-over")
            self.assertEqual(ctx.exception.errno, errno_mod.ELOOP)
            self.assertIn(f"maximum depth ({max_depth})", ctx.exception.strerror or "")
            self.assertTrue((victim / "deep").is_dir())
        finally:
            os.close(parent_fd)

    def test_stage_open_failure_removes_stage_dir(self):
        """Forced os.open failure right after mkdir removes the stage dir cleanly."""
        b_file = self.backup_root / "open-fail.conf"
        b_file.write_text("v1\n")
        t_file = self.target_root / "open-fail.conf"
        t_file.write_text("v2\n")

        res = self._run_restore(
            b_file,
            t_file,
            extra_env={"AF_TEST_RESTORE_STAGE_OPEN_FAIL": "1"},
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("[ERROR]", res.stderr)
        self.assertNotIn("Traceback", res.stderr)
        self.assertEqual(t_file.read_text(), "v2\n")
        self.assertEqual(
            list(self.target_root.glob("*.af-restore.*")),
            [],
            "Stage directory leaked after os.open failure (P6)",
        )

    def test_post_swap_cleanup_failure_warns_and_exits_zero(self):
        """Cleanup failure after final rename warns with full stage path and exits 0."""
        b_dir = self.backup_root / "nit2-backup"
        b_dir.mkdir()
        (b_dir / "state.txt").write_text("BACKUP_V1\n")
        t_dir = self.target_root / "nit2-live"
        t_dir.mkdir()
        (t_dir / "state.txt").write_text("LIVE_V2\n")

        res = self._run_restore(
            b_dir,
            t_dir,
            extra_env={"AF_TEST_RESTORE_RACE_DEEP_PREVIOUS": "1"},
        )
        stages = list(self.target_root.glob("*.af-restore.*"))
        for st_dir in stages:
            self.addCleanup(self._remove_tree_fd, st_dir)

        self.assertEqual(res.returncode, 0, f"Post-swap cleanup failure must exit 0: {res.stderr}")
        self.assertEqual((t_dir / "state.txt").read_text(), "BACKUP_V1\n")
        self.assertEqual(len(stages), 1, f"Expected preserved stage dir after depth-capped cleanup, got {stages}")
        self.assertIn("[WARN]", res.stderr)
        self.assertIn(str(stages[0]), res.stderr)
        self.assertIn("maximum depth (4096)", res.stderr)
        self.assertNotIn("Traceback", res.stderr)

    def test_snapshot_app_state_refuses_deep_tree_before_copy(self):
        """Shell capture refuses depth > 4096 before cp -a and accepts 1050-level trees."""
        max_depth = 4096
        snap_helpers = common_functions("safe_config_python", "validate_config_paths", "snapshot_app_state")
        script = (
            "set -euo pipefail\n"
            'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
            'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
            f"{snap_helpers}\n"
            'snapshot_app_state "$1" "$2"\n'
        )
        env = dict(os.environ, TEST_ROOT=str(self.root))

        # 1. MAX + 1 (depth 4097): refused before cp -a; backup/state/0 never created.
        deep_app = self.target_root / "capture-over"
        deep_app.mkdir()
        self._build_deep_chain(deep_app, "deep", max_depth, leaf_bytes=b"TOO_DEEP")
        self.addCleanup(self._remove_tree_fd, deep_app)

        bk_over = self.backup_root / "bk-over"
        bk_over.mkdir()
        os.chmod(bk_over, 0o700)
        res_over = self._exec_bash_script(script, bk_over, deep_app, env=env, timeout=30)
        self.assertNotEqual(res_over.returncode, 0, "snapshot_app_state must refuse depth > 4096")
        self.assertIn(f"maximum depth ({max_depth})", res_over.stderr)
        self.assertIn("the update was not started", res_over.stderr)
        self.assertIn("…", res_over.stderr)
        self.assertFalse((bk_over / "state/0").exists(), "cp -a must not run after depth refusal")
        self.assertFalse((bk_over / "state/complete").exists())

        # 2. 1050-level tree (matching dagu/houndarr installer tests): capture succeeds.
        ok_app = self.target_root / "capture-1050"
        ok_app.mkdir()
        self._build_deep_chain(ok_app, "deep", 1050, leaf_bytes=b"DAGU_OK")
        self.addCleanup(self._remove_tree_fd, ok_app)

        bk_ok = self.backup_root / "bk-1050"
        bk_ok.mkdir()
        os.chmod(bk_ok, 0o700)
        self.addCleanup(self._remove_tree_fd, bk_ok)
        res_ok = self._exec_bash_script(script, bk_ok, ok_app, env=env, timeout=30)
        self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
        self.assertTrue((bk_ok / "state/complete").is_file())
        self.assertEqual(self._read_deep_leaf(bk_ok / "state/0", "deep", 1050), b"DAGU_OK")

        # 3. 2100-level `d` chain (depth <= 4096, path length > PATH_MAX 4096 bytes) must be
        #    refused cleanly by the pre-check up front, not with a raw `cp` ENAMETOOLONG error.
        pathmax_app = self.target_root / "capture-pathmax"
        pathmax_app.mkdir()
        self._build_deep_chain(pathmax_app, "deep", 2100, leaf_bytes=b"PAST_PATH_MAX")
        self.addCleanup(self._remove_tree_fd, pathmax_app)

        bk_pm = self.backup_root / "bk-pathmax"
        bk_pm.mkdir()
        os.chmod(bk_pm, 0o700)
        res_pm = self._exec_bash_script(script, bk_pm, pathmax_app, env=env, timeout=30)
        self.assertNotEqual(res_pm.returncode, 0, "snapshot_app_state must refuse paths > PATH_MAX up front")
        self.assertIn("PATH_MAX", res_pm.stderr)
        self.assertIn("the update was not started", res_pm.stderr)
        self.assertNotIn("cp: cannot", res_pm.stderr)
        self.assertFalse((bk_pm / "state/0").exists(), "cp -a must not run after PATH_MAX refusal")
        self.assertFalse((bk_pm / "state/complete").exists())

    def test_snapshot_app_state_path_max_boundary_is_byte_exact(self):
        """The longest path, in the app or its backup, may be 4095 bytes; 4096 is refused before cp -a."""
        snap_helpers = common_functions("safe_config_python", "validate_config_paths", "snapshot_app_state")
        script = (
            "set -euo pipefail\n"
            'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
            'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
            f"{snap_helpers}\n"
            'snapshot_app_state "$1" "$2"\n'
        )
        env = dict(os.environ, TEST_ROOT=str(self.root))
        dir_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC

        # (label, app dir name, backup dir name, longest path in bytes, accepted)
        cases = [
            ("app path 4095", "pm-app-ok" + "a" * 80, "pm-bk1", 4095, True),
            ("app path 4096", "pm-app-over" + "a" * 80, "pm-bk2", 4096, False),
            ("backup path 4095", "pm-a3", "pm-bk-ok" + "b" * 80, 4095, True),
            ("backup path 4096", "pm-a4", "pm-bk-over" + "b" * 80, 4096, False),
        ]
        for label, app_name, backup_name, longest, accepted in cases:
            with self.subTest(label):
                app = self.target_root / app_name
                backup = self.backup_root / backup_name
                app.mkdir()
                backup.mkdir(mode=0o700)
                self.addCleanup(self._remove_tree_fd, app)
                self.addCleanup(self._remove_tree_fd, backup)
                app_len, copy_len = len(os.fsencode(app)), len(os.fsencode(backup / "state/0"))
                self.assertEqual(app_len > copy_len, label.startswith("app"), "fixture prefix lengths")

                # <prefix>/deep/d/…/d/<leaf>: only the file leaf reaches the limit, never a directory.
                rest = longest - max(app_len, copy_len) - len("/deep") - len("/")
                leaf = "L" * (10 + rest % 2)
                levels = (rest - len(leaf)) // 2
                self.assertEqual(len("/d") * levels + len(leaf), rest)
                self._build_deep_chain(app, "deep", levels)

                def open_bottom(base):
                    cur = os.open(base, dir_flags)
                    for name in ["deep"] + ["d"] * levels:
                        nxt = os.open(name, dir_flags, dir_fd=cur)
                        os.close(cur)
                        cur = nxt
                    return cur

                bottom = open_bottom(app)
                os.close(os.open(leaf, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644, dir_fd=bottom))
                os.close(bottom)

                res = self._exec_bash_script(script, backup, app, env=env, timeout=30)
                self.assertNotIn("cp: ", res.stderr)
                if accepted:
                    self.assertEqual(res.returncode, 0, res.stderr)
                    bottom = open_bottom(backup / "state/0")
                    self.assertEqual(os.listdir(bottom), [leaf])
                    os.close(bottom)
                else:
                    self.assertNotEqual(res.returncode, 0)
                    self.assertIn("is 4096 bytes; PATH_MAX allows at most 4095", res.stderr)
                    self.assertIn("the update was not started", res.stderr)
                    self.assertFalse((backup / "state/0").exists())

    def _run_state_script(self, body, *args, extra_env=None, timeout=60):
        helpers = common_functions(
            "safe_config_python",
            "validate_config_paths",
            "snapshot_app_state",
            "restore_app_state",
            "safe_restore_path_from_backup",
        )
        script = (
            "set -euo pipefail\n"
            'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
            'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
            f"{helpers}\n"
            f"{body}\n"
        )
        env = self._clean_test_env(os.environ)
        env["TEST_ROOT"] = str(self.root)
        if extra_env:
            for k, v in extra_env.items():
                if v is None:
                    env.pop(k, None)
                else:
                    env[k] = str(v)
        return self._exec_bash_script(script, *args, env=env, timeout=timeout)

    def test_filtered_snapshot_parity_table(self):
        """Shared checked-in table matches shell is_excluded across all 6 filters."""
        import json
        import re

        src_text = (Path(__file__).resolve().parent.parent / "packages/lib/state_restore.sh").read_text()
        m_block = re.search(
            r"^(VALID_FILTERS\s*=.*?^def is_excluded\(.*?\n)(?=^_RENAMEAT2\b)",
            src_text,
            re.S | re.M,
        )
        self.assertIsNotNone(m_block, "Could not locate VALID_FILTERS / is_excluded in state_restore.sh")
        ns = {"os": os}
        exec(m_block.group(1), ns)
        is_excluded = ns["is_excluded"]

        table_path = Path(__file__).resolve().parent / "fixtures/snapshot_filter_parity.json"
        cases = json.loads(table_path.read_text(encoding="utf-8"))
        self.assertGreaterEqual(len(cases), 50)
        for case in cases:
            if "rel_hex" in case:
                rel_str = bytes.fromhex(case["rel_hex"]).decode("utf-8", "surrogateescape")
            else:
                rel_str = case["rel"]
            rel_parts = tuple(rel_str.split("/"))
            actual = is_excluded(case["filter"], rel_parts, case["is_dir"])
            self.assertEqual(
                actual,
                case["excluded"],
                f"parity mismatch for filter={case['filter']} rel={rel_str!r} is_dir={case['is_dir']}",
            )

    def test_filtered_copy_symlink_swap_race_refused_without_reading_outside(self):
        """Swapping an ancestor to a symlink during filtered copy is refused."""
        outside = self.root / "outside-copy-secret"
        outside.mkdir()
        (outside / "etc_shadow_secret.txt").write_text("TOP_SECRET_OUTSIDE\n")

        jf_dir = self.root / "var/lib/jellyfin"
        (jf_dir / "data").mkdir(parents=True)
        (jf_dir / "data/jellyfin.db").write_text("original-db\n")
        (jf_dir / "cache").mkdir()
        (jf_dir / "cache/blob").write_text("heavy-cache\n")

        bk = self.backup_root / "bk-copy-race"
        bk.mkdir(mode=0o700)
        res = self._run_state_script(
            'snapshot_app_state "$1" "$2"',
            bk,
            jf_dir,
            extra_env={
                "AF_TEST_COPY_SWAP_DIR_REL": "data",
                "AF_TEST_COPY_SWAP_SYMLINK": str(outside),
            },
        )
        self.assertNotEqual(res.returncode, 0, "Filtered copy must refuse symlink swap with ELOOP")
        self.assertFalse((bk / "state/0").exists(), "Partial backup must be cleaned up on copy failure")
        self.assertFalse((bk / "state/0.af-filtered").exists())
        self.assertFalse((bk / "state/complete").exists())
        # Verify nothing from outside was copied anywhere under backup
        self.assertEqual(list(bk.rglob("*etc_shadow_secret*")), [])

    def test_filtered_retain_symlink_swap_race_refused_and_reverted(self):
        """Swapping an ancestor to a symlink during retain (dst or src) is refused and reverted."""
        for side in ("dst", "src"):
            with self.subTest(swap_side=side):
                case_root = self.root / f"retain-race-{side}"
                outside = case_root / "outside"
                outside.mkdir(parents=True)
                outside_file = outside / "sentinel.txt"
                outside_file.write_text("OUTSIDE_INTACT\n")
                os.chmod(outside, 0o755)
                outside_mode_before = stat.S_IMODE(outside.lstat().st_mode)
                outside_mtime_before = outside.lstat().st_mtime_ns
                outside_entries_before = sorted(os.listdir(outside))

                jf_dir = case_root / "var/lib/jellyfin"
                (jf_dir / "data/trickplay").mkdir(parents=True)
                (jf_dir / "data/jellyfin.db").write_text("original-db\n")
                tp = jf_dir / "data/trickplay/0.bif"
                tp.write_text("live-trickplay\n")
                tp_ino = tp.lstat().st_ino

                bk = self.backup_root / f"bk-retain-race-{side}"
                bk.mkdir(mode=0o700)
                snap = self._run_state_script('snapshot_app_state "$1" "$2"', bk, jf_dir)
                self.assertEqual(snap.returncode, 0, snap.stderr)

                (jf_dir / "data/jellyfin.db").write_text("live-mutated-db\n")
                res = self._run_state_script(
                    'restore_app_state "$1"',
                    bk,
                    extra_env={
                        "AF_TEST_RETAIN_SWAP_DIR_REL": "data",
                        "AF_TEST_RETAIN_SWAP_SYMLINK": str(outside),
                        "AF_TEST_RETAIN_SWAP_SIDE": side,
                    },
                )
                self.assertNotEqual(res.returncode, 0, f"Retain must refuse {side}-side symlink swap")
                # Outside dir must be completely untouched (no rename/create/chmod/chown)
                self.assertEqual(sorted(os.listdir(outside)), outside_entries_before)
                self.assertEqual(outside_file.read_text(), "OUTSIDE_INTACT\n")
                self.assertEqual(stat.S_IMODE(outside.lstat().st_mode), outside_mode_before)
                self.assertEqual(outside.lstat().st_mtime_ns, outside_mtime_before)
                # Live tree must have reverted cleanly with no stage directory left behind
                self.assertEqual(list((case_root / "var/lib").glob("*.af-restore.*")), [])
                if side == "dst":
                    self.assertEqual((jf_dir / "data/jellyfin.db").read_text(), "live-mutated-db\n")
                    self.assertEqual((jf_dir / "data/trickplay/0.bif").lstat().st_ino, tp_ino)

    def test_filtered_planted_symlinks_match_policy_without_following(self):
        """Shell matches Rust filter policy for all 6 filters and never follows outside."""
        outside = self.root / "outside-planted"
        outside.mkdir()
        outside_secret = outside / "secret.txt"
        outside_secret.write_text("DO_NOT_READ_OR_TOUCH\n")
        outside_ino = outside_secret.lstat().st_ino

        cases = [
            ("jellyfin", "var/lib/jellyfin", "media-server", "config/system.xml", [("data", False), ("cache", False)]),
            ("silo", "var/lib/silo", "silo", "config/app.conf", [("data", False), ("cache", True)]),
            ("nextcloud", "var/www/nextcloud", "nextcloud", "config/config.php", [("data", True), ("cache", False)]),
            (
                "paperless",
                "var/lib/paperless",
                "paperless",
                "config/paperless.conf",
                [("data", False), ("cache", False), ("media", True)],
            ),
            (
                "plex",
                "var/lib/plexmediaserver",
                "plex",
                "Library/Application Support/Plex Media Server/Preferences.xml",
                [
                    ("data", False),
                    ("cache", False),
                    ("Library/Application Support/Plex Media Server/Cache", True),
                ],
            ),
            (
                "calibre",
                "var/lib/calibre-library",
                "calibre",
                "metadata.db",
                [("data", True), ("cache", True), ("extra.db", False)],
            ),
        ]
        for label, logical, expected_filter, kept_rel, symlinks in cases:
            with self.subTest(app=label):
                case_root = self.root / f"planted-{label}"
                app_dir = case_root / logical
                kept_file = app_dir / kept_rel
                kept_file.parent.mkdir(parents=True, exist_ok=True)
                kept_file.write_text("original\n")

                orig_inos = {}
                for link_rel, _excluded in symlinks:
                    lp = app_dir / link_rel
                    lp.parent.mkdir(parents=True, exist_ok=True)
                    lp.symlink_to(outside)
                    orig_inos[link_rel] = lp.lstat().st_ino

                bk = self.backup_root / f"bk-planted-{label}"
                bk.mkdir(mode=0o700)
                snap = self._run_state_script('snapshot_app_state "$1" "$2"', bk, app_dir)
                self.assertEqual(snap.returncode, 0, snap.stderr)
                self.assertEqual((bk / "state/0.af-filtered").read_text().strip(), expected_filter)

                for link_rel, excluded in symlinks:
                    bp = bk / "state/0" / link_rel
                    if excluded:
                        self.assertFalse(bp.is_symlink() or bp.exists(), f"{label}: excluded {link_rel} must not be in backup")
                    else:
                        self.assertTrue(bp.is_symlink(), f"{label}: non-excluded {link_rel} must remain a symlink in backup")
                        self.assertEqual(os.readlink(bp), str(outside))
                self.assertEqual(list((bk / "state/0").rglob("secret.txt")), [])

                kept_file.write_text("mutated\n")
                rest = self._run_state_script('restore_app_state "$1"', bk)
                self.assertEqual(rest.returncode, 0, rest.stderr)
                self.assertEqual(kept_file.read_text(), "original\n")

                for link_rel, excluded in symlinks:
                    lp = app_dir / link_rel
                    self.assertTrue(lp.is_symlink(), f"{label}: {link_rel} must remain a symlink after restore")
                    self.assertEqual(os.readlink(lp), str(outside))
                    if excluded:
                        self.assertEqual(lp.lstat().st_ino, orig_inos[link_rel], f"{label}: excluded symlink {link_rel} must be retained by rename")

                self.assertEqual(outside_secret.read_text(), "DO_NOT_READ_OR_TOUCH\n")
                self.assertEqual(outside_secret.lstat().st_ino, outside_ino)

    def test_filtered_retain_conflict_reverts_cleanly_and_double_failure_preserves_stage(self):
        """empty-dir and file conflicts revert with same inodes; double failure preserves stage."""
        # Subtest A: MediaServer — cache sorts before data so cache always moves before data/trickplay conflicts.
        case_a = self.root / "retain-conflict-a"
        jf = case_a / "var/lib/jellyfin"
        (jf / "cache").mkdir(parents=True)
        (jf / "data/trickplay").mkdir(parents=True)
        (jf / "metadata").mkdir(parents=True)
        (jf / "data/jellyfin.db").write_text("original-db\n")
        cache_file = jf / "cache/thumb.bin"
        cache_file.write_text("live-cache\n")
        cache_ino = cache_file.lstat().st_ino
        meta_file = jf / "metadata/poster.jpg"
        meta_file.write_text("live-poster\n")
        meta_ino = meta_file.lstat().st_ino
        tp_file = jf / "data/trickplay/0.bif"
        tp_file.write_text("live-tp\n")
        tp_ino = tp_file.lstat().st_ino

        bk_a = self.backup_root / "bk-retain-conflict-a"
        bk_a.mkdir(mode=0o700)
        self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk_a, jf).returncode, 0)
        # Plant EMPTY conflicting dir in backup so plain os.rename would silently overwrite it!
        (bk_a / "state/0/data/trickplay").mkdir(parents=True)
        (jf / "data/jellyfin.db").write_text("before-conflict\n")

        res_a = self._run_state_script('restore_app_state "$1"', bk_a)
        self.assertNotEqual(res_a.returncode, 0, "RENAME_NOREPLACE must refuse empty-dir conflict")
        self.assertEqual((jf / "data/jellyfin.db").read_text(), "before-conflict\n")
        self.assertEqual(cache_file.read_text(), "live-cache\n")
        self.assertEqual(cache_file.lstat().st_ino, cache_ino)
        self.assertEqual(meta_file.read_text(), "live-poster\n")
        self.assertEqual(meta_file.lstat().st_ino, meta_ino)
        self.assertEqual(tp_file.read_text(), "live-tp\n")
        self.assertEqual(tp_file.lstat().st_ino, tp_ino)
        self.assertEqual(list((case_a / "var/lib").glob("*.af-restore.*")), [])

        # Confirm that cache really was moved into the restored tree before data/trickplay conflicted
        # by injecting a failure right after the first payload moves.
        res_mid = self._run_restore(
            bk_a / "state/0",
            jf,
            extra_env={"AF_TEST_RESTORE_RAISE_AT": "mid_retain"},
        )
        self.assertNotEqual(res_mid.returncode, 0)
        mid_stages = list((case_a / "var/lib").glob(".jellyfin.af-restore.*"))
        self.assertEqual(len(mid_stages), 1)
        self.assertTrue((jf / "cache/thumb.bin").is_file(), "cache must move before data/trickplay conflicts")
        self.assertEqual((jf / "cache/thumb.bin").lstat().st_ino, cache_ino)
        self.assertTrue((mid_stages[0] / "previous/data/trickplay/0.bif").is_file())
        # Restore fixture back to clean pre-conflict state for Subtest C below.
        os.rename(jf / "cache", mid_stages[0] / "previous/cache")
        shutil.rmtree(jf)
        os.rename(mid_stages[0] / "previous", jf)
        shutil.rmtree(mid_stages[0])

        # Subtest B: Calibre — regular file conflict (plain os.rename would silently replace a regular file!)
        case_b = self.root / "retain-conflict-b"
        cal = case_b / "var/lib/calibre-library"
        cal.mkdir(parents=True)
        (cal / "metadata.db").write_text("orig-cal\n")
        book = cal / "book.epub"
        book.write_text("live-book\n")
        book_ino = book.lstat().st_ino

        bk_b = self.backup_root / "bk-retain-conflict-b"
        bk_b.mkdir(mode=0o700)
        self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk_b, cal).returncode, 0)
        (bk_b / "state/0/book.epub").write_text("conflict-book\n")
        (cal / "metadata.db").write_text("live-cal\n")

        res_b = self._run_state_script('restore_app_state "$1"', bk_b)
        self.assertNotEqual(res_b.returncode, 0, "RENAME_NOREPLACE must refuse file-onto-file conflict")
        self.assertEqual((cal / "metadata.db").read_text(), "live-cal\n")
        self.assertEqual(book.read_text(), "live-book\n")
        self.assertEqual(book.lstat().st_ino, book_ino)
        self.assertEqual(list((case_b / "var/lib").glob("*.af-restore.*")), [])

        # Subtest C: Double failure — retain conflicts AND swap revert is blocked; nothing deleted, stage path named!
        res_c = self._run_state_script(
            'restore_app_state "$1"',
            bk_a,
            extra_env={"AF_TEST_RETAIN_BLOCK_REVERT": "1"},
        )
        self.assertNotEqual(res_c.returncode, 0)
        stages = list((case_a / "var/lib").glob(".jellyfin.af-restore.*"))
        self.assertEqual(len(stages), 1, f"Expected preserved stage dir on double failure, got {stages}")
        stage_prev = stages[0] / "previous"
        self.assertIn(str(stage_prev), res_c.stderr)
        self.assertTrue((stages[0] / "failed-restored").is_dir(), "Nothing must be deleted on double failure")
        self.assertEqual((stage_prev / "data/jellyfin.db").read_text(), "before-conflict\n")
        self.assertEqual((stage_prev / "metadata/poster.jpg").lstat().st_ino, meta_ino)
        self.assertEqual((stage_prev / "data/trickplay/0.bif").lstat().st_ino, tp_ino)

    def test_filtered_retain_created_parents_inherit_owner_mode_and_times(self):
        """Missing parent dirs created during retain inherit owner, mode, and times."""
        case = self.root / "retain-created-parents"
        jf = case / "var/lib/jellyfin"
        (jf / "config").mkdir(parents=True)
        (jf / "config/system.xml").write_text("orig\n")

        bk = self.backup_root / "bk-created-parents"
        bk.mkdir(mode=0o700)
        # Snapshot BEFORE data/nested exists, so backup lacks data/nested!
        self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk, jf).returncode, 0)
        self.assertFalse((bk / "state/0/data").exists())

        nested = jf / "data/nested"
        (nested / "trickplay").mkdir(parents=True)
        tp = nested / "trickplay/clip.bif"
        tp.write_text("live-clip\n")
        tp_ino = tp.lstat().st_ino
        os.chmod(nested, 0o750)
        target_mtime_ns = 1_700_000_123_000_000_000
        os.utime(nested, ns=(target_mtime_ns, target_mtime_ns))
        live_st = nested.lstat()

        (jf / "config/system.xml").write_text("mutated\n")
        res = self._run_state_script('restore_app_state "$1"', bk)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual((jf / "config/system.xml").read_text(), "orig\n")
        self.assertEqual(tp.lstat().st_ino, tp_ino)

        restored_st = nested.lstat()
        self.assertEqual((restored_st.st_uid, restored_st.st_gid), (live_st.st_uid, live_st.st_gid))
        self.assertEqual(stat.S_IMODE(restored_st.st_mode), 0o750)
        self.assertEqual(restored_st.st_mtime_ns, target_mtime_ns)

    def test_filtered_bad_and_symlinked_marker_refused_before_touching_live_data(self):
        """Unknown filter name and symlinked marker are refused with live data untouched."""
        for kind in ("unknown", "symlink"):
            with self.subTest(marker=kind):
                case = self.root / f"bad-marker-{kind}"
                jf = case / "var/lib/jellyfin"
                jf.mkdir(parents=True)
                live_db = jf / "jellyfin.db"
                live_db.write_text("live-untouched\n")
                live_ino = live_db.lstat().st_ino

                bk = self.backup_root / f"bk-bad-marker-{kind}"
                bk.mkdir(mode=0o700)
                self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk, jf).returncode, 0)
                marker = bk / "state/0.af-filtered"
                marker.unlink()
                if kind == "unknown":
                    marker.write_text("bogus-filter\n")
                else:
                    real_marker = case / "real-marker"
                    real_marker.write_text("media-server\n")
                    marker.symlink_to(real_marker)

                res = self._run_state_script('restore_app_state "$1"', bk)
                self.assertNotEqual(res.returncode, 0, f"Bad marker ({kind}) must be refused")
                self.assertEqual(live_db.read_text(), "live-untouched\n")
                self.assertEqual(live_db.lstat().st_ino, live_ino)
                self.assertEqual(list((case / "var/lib").glob("*.af-restore.*")), [])

    def test_filtered_deep_excluded_folder_4200_levels_and_path_max_exemption(self):
        """4200-level excluded dir never blocks snapshot/rollback; PATH_MAX exempt on filtered copy."""
        case = self.root / "deep-excluded-shell"
        jf = case / "var/lib/jellyfin"
        (jf / "data").mkdir(parents=True)
        (jf / "data/jellyfin.db").write_text("orig-db\n")
        self.addCleanup(self._remove_tree_fd, case)

        # 1. Literal 4200 levels inside excluded `cache/`
        self._build_deep_chain(jf, "cache", 4200, leaf_bytes=b"DEEP_CACHE")
        cache_ino = (jf / "cache").lstat().st_ino

        # 2. Non-excluded 16-level x 255-byte chain (> PATH_MAX 4096 bytes, depth 16 <= 4096)
        dir_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
        seg = "x" * 255
        cur = os.open(jf / "data", dir_flags)
        try:
            for _ in range(16):
                os.mkdir(seg, 0o755, dir_fd=cur)
                nxt = os.open(seg, dir_flags, dir_fd=cur)
                os.close(cur)
                cur = nxt
            fd = os.open("long_leaf.txt", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644, dir_fd=cur)
            os.write(fd, b"LONG_PATH_OK")
            os.close(fd)
        finally:
            os.close(cur)

        bk = self.backup_root / "bk-deep-excluded"
        bk.mkdir(mode=0o700)
        self.addCleanup(self._remove_tree_fd, bk)
        snap = self._run_state_script('snapshot_app_state "$1" "$2"', bk, jf)
        self.assertEqual(snap.returncode, 0, f"4200-level excluded cache and >PATH_MAX filtered copy must pass: {snap.stderr}")
        self.assertFalse((bk / "state/0/cache").exists())

        (jf / "data/jellyfin.db").write_text("mutated-db\n")
        rest = self._run_state_script('restore_app_state "$1"', bk)
        self.assertEqual(rest.returncode, 0, f"4200-level excluded cache must not block rollback: {rest.stderr}")
        self.assertEqual((jf / "data/jellyfin.db").read_text(), "orig-db\n")
        self.assertEqual((jf / "cache").lstat().st_ino, cache_ino)
        self.assertEqual(self._read_deep_leaf(jf, "cache", 4200), b"DEEP_CACHE")

        # 3. Non-excluded 4097-level dir inside filtered tree MUST still be refused by snapshot capture
        case_over = self.root / "deep-nonexcl-shell"
        jf_over = case_over / "var/lib/jellyfin"
        jf_over.mkdir(parents=True)
        self.addCleanup(self._remove_tree_fd, case_over)
        self._build_deep_chain(jf_over, "data", 4097, leaf_bytes=b"TOO_DEEP")
        bk_over = self.backup_root / "bk-deep-nonexcl"
        bk_over.mkdir(mode=0o700)
        self.addCleanup(self._remove_tree_fd, bk_over)
        res_over = self._run_state_script('snapshot_app_state "$1" "$2"', bk_over, jf_over)
        self.assertNotEqual(res_over.returncode, 0, "Non-excluded depth > 4096 must still be refused")
        self.assertIn("the update was not started", res_over.stderr)
        self.assertFalse((bk_over / "state/0").exists())

    def test_filtered_copy_preserves_user_xattrs_and_refuses_mountpoint_retain(self):
        """user.* xattrs round-trip through filtered copy; mountpoint retain refused."""
        # Part A: user.* xattrs through filtered copy + restore
        case_x = self.root / "filtered-xattr"
        jf = case_x / "var/lib/jellyfin"
        (jf / "data").mkdir(parents=True)
        db = jf / "data/jellyfin.db"
        db.write_text("xattr-orig\n")
        xattr_supported = hasattr(os, "setxattr")
        if xattr_supported:
            try:
                os.setxattr(db, "user.aetherflow.file", b"file-val")
                os.setxattr(jf / "data", "user.aetherflow.dir", b"dir-val")
            except OSError as exc:
                if exc.errno in (errno.EOPNOTSUPP, errno.ENOTSUP):
                    xattr_supported = False
                else:
                    raise

        if xattr_supported:
            bk_x = self.backup_root / "bk-filtered-xattr"
            bk_x.mkdir(mode=0o700)
            self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk_x, jf).returncode, 0)
            self.assertEqual(os.getxattr(bk_x / "state/0/data/jellyfin.db", "user.aetherflow.file"), b"file-val")
            self.assertEqual(os.getxattr(bk_x / "state/0/data", "user.aetherflow.dir"), b"dir-val")
            os.removexattr(db, "user.aetherflow.file")
            os.removexattr(jf / "data", "user.aetherflow.dir")
            db.write_text("mutated\n")
            rest = self._run_state_script('restore_app_state "$1"', bk_x)
            self.assertEqual(rest.returncode, 0, rest.stderr)
            self.assertEqual(os.getxattr(db, "user.aetherflow.file"), b"file-val")
            self.assertEqual(os.getxattr(jf / "data", "user.aetherflow.dir"), b"dir-val")

        # Part B: mountpoint payload during retain (different filesystem via unshare -rm tmpfs)
        probe = subprocess.run(
            ["unshare", "-rm", "true"], capture_output=True, text=True, timeout=10
        )
        if probe.returncode == 0:
            helpers = common_functions(
                "safe_config_python",
                "validate_config_paths",
                "snapshot_app_state",
                "restore_app_state",
                "safe_restore_path_from_backup",
            )
            case_m = self.root / "filtered-mountpoint"
            jf_m = case_m / "var/lib/jellyfin"
            (jf_m / "data").mkdir(parents=True)
            (jf_m / "cache").mkdir(parents=True)
            (jf_m / "data/jellyfin.db").write_text("orig-mnt\n")
            bk_m = self.backup_root / "bk-filtered-mnt"
            bk_m.mkdir(mode=0o700)
            self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk_m, jf_m).returncode, 0)
            (jf_m / "data/jellyfin.db").write_text("live-before-mnt-fail\n")

            ns_script = (
                "set -euo pipefail\n"
                'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
                'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
                f"{helpers}\n"
                'mount -t tmpfs tmpfs "$2/cache"\n'
                'printf "on-tmpfs" > "$2/cache/mounted.bin"\n'
                'rc=0; restore_app_state "$1" || rc=$?\n'
                'test "$rc" -ne 0\n'
                'grep -qx "live-before-mnt-fail" "$2/data/jellyfin.db"\n'
                'grep -qx "on-tmpfs" "$2/cache/mounted.bin"\n'
                'umount "$2/cache"\n'
            )
            res_m = self._exec_bash_script(
                ns_script,
                bk_m,
                jf_m,
                env=dict(os.environ, TEST_ROOT=str(self.root)),
                timeout=30,
                prefix_cmd=["unshare", "-rm"],
            )
            self.assertEqual(res_m.returncode, 0, f"Mountpoint retain refusal failed: {res_m.stderr}")

    def test_removal_without_backup_refuses_mount_points(self):
        """With no backup the new tree is deleted, but never when it is, or contains, a mount point."""
        probe = subprocess.run(["unshare", "-rm", "true"], capture_output=True, text=True, timeout=10)
        if probe.returncode != 0:
            self.skipTest("unprivileged mount namespaces are not available")
        helpers = common_functions("safe_config_python", "validate_config_paths", "safe_restore_path_from_backup")
        # The nested bind mount is on the same filesystem, so only the mount table shows it.
        for name, mount_cmd, mounted in (
            ("whole", 'mount -t tmpfs tmpfs "$2"', "."),
            ("nested-bind", 'mount --bind "$3" "$2/media"', "media"),
        ):
            with self.subTest(mount=name):
                case = self.root / f"mounted-{name}"
                target = case / "opt/app"
                (target / "media").mkdir(parents=True)
                outside = case / "outside"
                outside.mkdir()
                ns_script = (
                    "set -euo pipefail\n"
                    'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
                    'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
                    f"{helpers}\n"
                    f"{mount_cmd}\n"
                    f'printf "keep" > "$2/{mounted}/user.bin"\n'
                    'rc=0; safe_restore_path_from_backup "$1" "$2" || rc=$?\n'
                    'test "$rc" -ne 0\n'
                    f'grep -qx "keep" "$2/{mounted}/user.bin"\n'
                )
                res = self._exec_bash_script(
                    ns_script,
                    self.backup_root / "no-such-backup",
                    target,
                    outside,
                    env=dict(os.environ, TEST_ROOT=str(self.root)),
                    timeout=30,
                    prefix_cmd=["unshare", "-rm"],
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn(f"Refusing recursive removal of a mount point: {target}", res.stderr)
                self.assertEqual([p.name for p in target.parent.iterdir()], ["app"], "No stage may be left behind")

    def test_filtered_retain_revert_failure_preserves_stage_and_names_paths(self):
        """When moving retained payloads back fails, keep stage and report both locations accurately."""
        case = self.root / "retain-revert-fail"
        jf = case / "var/lib/jellyfin"
        (jf / "cache").mkdir(parents=True)
        (jf / "data/subtitles").mkdir(parents=True)
        (jf / "data/trickplay").mkdir(parents=True)
        (jf / "data/jellyfin.db").write_text("orig-db\n")
        cache_f = jf / "cache/c.bin"
        cache_f.write_text("live-cache\n")
        cache_ino = cache_f.lstat().st_ino
        sub_f = jf / "data/subtitles/s.srt"
        sub_f.write_text("live-sub\n")
        sub_ino = sub_f.lstat().st_ino
        tp_f = jf / "data/trickplay/0.bif"
        tp_f.write_text("live-tp\n")
        tp_ino = tp_f.lstat().st_ino

        bk = self.backup_root / "bk-retain-revert-fail"
        bk.mkdir(mode=0o700)
        self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk, jf).returncode, 0)
        (bk / "state/0/data/trickplay").mkdir(parents=True)
        (jf / "data/jellyfin.db").write_text("live-mutated\n")

        res = self._run_state_script(
            'restore_app_state "$1"',
            bk,
            extra_env={"AF_TEST_RETAIN_REVERT_FAIL": "cache"},
        )
        self.assertNotEqual(res.returncode, 0)
        stages = list((case / "var/lib").glob(".jellyfin.af-restore.*"))
        self.assertEqual(len(stages), 1, f"Stage must survive revert failure: {stages}")
        stage = stages[0]
        prev = stage / "previous"
        self.assertTrue((stage / "RECOVERY").is_file(), "RECOVERY note must survive revert failure")
        # Un-reverted payload stays under target; already-reverted and unmoved payloads are under previous.
        self.assertEqual((jf / "data/jellyfin.db").read_text(), "orig-db\n")
        self.assertEqual((jf / "cache/c.bin").read_text(), "live-cache\n")
        self.assertEqual((jf / "cache/c.bin").lstat().st_ino, cache_ino)
        self.assertEqual((prev / "data/jellyfin.db").read_text(), "live-mutated\n")
        self.assertEqual((prev / "data/subtitles/s.srt").lstat().st_ino, sub_ino)
        self.assertEqual((prev / "data/trickplay/0.bif").lstat().st_ino, tp_ino)
        # Warning names un-reverted payload full path, target, stage/previous, and backup.
        self.assertIn("Failed to move retained payloads back", res.stderr)
        self.assertIn(str(jf / "cache"), res.stderr)
        self.assertIn(f"they remain under {jf}, which now holds the restored snapshot;", res.stderr)
        self.assertIn(f"the pre-restore tree, including payloads already moved back, is at {prev};", res.stderr)
        self.assertIn(f"backup remains at {bk / 'state/0'}", res.stderr)

    def test_filtered_retain_revert_target_hijack_and_empty_blocker_preserve_stage(self):
        """Target identity swap and empty blocker dir during retain revert both preserve stage without loss."""
        for label, extra in (
            ("target_hijack", {"AF_TEST_RETAIN_SWAP_TARGET_BEFORE_REVERT": "1"}),
            ("empty_blocker", {"AF_TEST_RETAIN_BLOCK_REVERT": "empty"}),
        ):
            with self.subTest(case=label):
                case = self.root / f"retain-revert-{label}"
                jf = case / "var/lib/jellyfin"
                (jf / "cache").mkdir(parents=True)
                (jf / "data/trickplay").mkdir(parents=True)
                (jf / "data/jellyfin.db").write_text("orig-db\n")
                cache_f = jf / "cache/c.bin"
                cache_f.write_text("live-cache\n")
                cache_ino = cache_f.lstat().st_ino
                tp_f = jf / "data/trickplay/0.bif"
                tp_f.write_text("live-tp\n")
                tp_ino = tp_f.lstat().st_ino

                bk = self.backup_root / f"bk-retain-revert-{label}"
                bk.mkdir(mode=0o700)
                self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk, jf).returncode, 0)
                (bk / "state/0/data/trickplay").mkdir(parents=True)
                (jf / "data/jellyfin.db").write_text("live-before-fail\n")

                res = self._run_state_script('restore_app_state "$1"', bk, extra_env=extra)
                self.assertNotEqual(res.returncode, 0, f"{label}: revert must refuse and fail")
                stages = list((case / "var/lib").glob(".jellyfin.af-restore.*"))
                self.assertEqual(len(stages), 1, f"{label}: stage must be preserved")
                prev = stages[0] / "previous"
                self.assertTrue((stages[0] / "RECOVERY").is_file())
                self.assertIn(str(prev), res.stderr)
                self.assertEqual((prev / "data/jellyfin.db").read_text(), "live-before-fail\n")
                self.assertEqual((prev / "cache/c.bin").lstat().st_ino, cache_ino)
                self.assertEqual((prev / "data/trickplay/0.bif").lstat().st_ino, tp_ino)

    def test_filtered_fifo_marker_refused_without_hanging(self):
        """A FIFO filter marker is rejected immediately via O_NONBLOCK without hanging."""
        case = self.root / "fifo-marker"
        jf = case / "var/lib/jellyfin"
        jf.mkdir(parents=True)
        db = jf / "jellyfin.db"
        db.write_text("live-intact\n")
        db_ino = db.lstat().st_ino

        bk = self.backup_root / "bk-fifo-marker"
        bk.mkdir(mode=0o700)
        self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk, jf).returncode, 0)
        marker = bk / "state/0.af-filtered"
        marker.unlink()
        os.mkfifo(marker, 0o600)

        res = self._run_state_script('restore_app_state "$1"', bk, timeout=5)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("non-regular filter marker", res.stderr)
        self.assertEqual(db.read_text(), "live-intact\n")
        self.assertEqual(db.lstat().st_ino, db_ino)
        self.assertEqual(list((case / "var/lib").glob("*.af-restore.*")), [])

    def test_filtered_copy_skips_af_backup_files(self):
        """Filtered snapshot capture skips installer .af-backup.* files while keeping normal state."""
        case = self.root / "skip-af-backup"
        jf = case / "var/lib/jellyfin"
        (jf / "data").mkdir(parents=True)
        (jf / "data/jellyfin.db").write_text("keep-me\n")
        (jf / "config.af-backup.1").write_text("skip-me\n")
        (jf / "data/nested.af-backup.2").write_text("skip-nested\n")

        bk = self.backup_root / "bk-skip-af-backup"
        bk.mkdir(mode=0o700)
        res = self._run_state_script('snapshot_app_state "$1" "$2"', bk, jf)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertTrue((bk / "state/0/data/jellyfin.db").is_file())
        self.assertFalse((bk / "state/0/config.af-backup.1").exists())
        self.assertFalse((bk / "state/0/data/nested.af-backup.2").exists())

    def _setup_interrupt_fixture(self, name, filtered, force_conflict=False):
        case = self.root / name
        if filtered:
            target = case / "var/lib/jellyfin"
            (target / "cache").mkdir(parents=True)
            (target / "data/subtitles").mkdir(parents=True)
            (target / "data/trickplay").mkdir(parents=True)
            (target / "metadata").mkdir(parents=True)
            (target / "data/jellyfin.db").write_text("backup-db\n")
            tracked = {
                "cache/c.bin": ("live-cache\n", None),
                "data/subtitles/s.srt": ("live-sub\n", None),
                "data/trickplay/0.bif": ("live-tp\n", None),
                "metadata/poster.jpg": ("live-poster\n", None),
            }
            for rel, (content, _) in list(tracked.items()):
                p = target / rel
                p.write_text(content)
                tracked[rel] = (content, p.lstat().st_ino)
        else:
            target = case / "var/lib/demoapp"
            (target / "data").mkdir(parents=True)
            (target / "data/app.db").write_text("backup-db\n")
            tracked = {}

        bk = self.backup_root / f"bk-{name}"
        bk.mkdir(mode=0o700)
        snap = self._run_state_script('snapshot_app_state "$1" "$2"', bk, target)
        self.assertEqual(snap.returncode, 0, snap.stderr)
        if filtered and force_conflict:
            (bk / "state/0/data/trickplay").mkdir(parents=True)

        if filtered:
            (target / "data/jellyfin.db").write_text("live-db\n")
        else:
            (target / "data/app.db").write_text("live-db\n")
            live_only = target / "data/live-only.txt"
            live_only.write_text("live-only-data\n")
            tracked["data/live-only.txt"] = ("live-only-data\n", live_only.lstat().st_ino)
        return case, target, bk, tracked

    def _assert_tracked_survived(self, target, stage_prev, tracked, require_in_target=False):
        for rel, (expected_text, expected_ino) in tracked.items():
            in_target = target / rel
            in_prev = (stage_prev / rel) if stage_prev is not None else None
            if require_in_target:
                self.assertTrue(in_target.is_file(), f"Missing tracked payload at target: {in_target}")
                self.assertEqual(in_target.read_text(), expected_text)
                self.assertEqual(in_target.lstat().st_ino, expected_ino)
            else:
                found = None
                if in_target.is_file():
                    found = in_target
                elif in_prev is not None and in_prev.is_file():
                    found = in_prev
                self.assertIsNotNone(found, f"Tracked payload {rel} lost from both {target} and {stage_prev}")
                self.assertEqual(found.read_text(), expected_text)
                self.assertEqual(found.lstat().st_ino, expected_ino)

    def test_restore_signals_and_exceptions_never_lose_live_data(self):
        """INT/TERM/HUP complete or revert cleanly via sigmask; unexpected raises preserve stage and RECOVERY."""
        matrix = [
            (False, "after_previous", False),
            (False, "after_swap", False),
            (False, "in_cleanup", False),
            (True, "after_previous", False),
            (True, "after_swap", False),
            (True, "mid_retain", False),
            (True, "before_revert", True),
            (True, "mid_revert", True),
            (True, "in_cleanup", False),
        ]
        for filtered, point, force_conflict in matrix:
            for fault in ("INT", "TERM", "HUP", "RAISE"):
                label = f"{'filt' if filtered else 'unfilt'}-{point}-{fault}"
                with self.subTest(case=label):
                    case, target, bk, tracked = self._setup_interrupt_fixture(
                        f"sig-{label}", filtered, force_conflict=force_conflict
                    )
                    extra = (
                        {"AF_TEST_RESTORE_RAISE_AT": point}
                        if fault == "RAISE"
                        else {"AF_TEST_RESTORE_SIGNAL_AT": f"{point}:{fault}"}
                    )
                    res = self._run_restore(bk / "state/0", target, extra_env=extra)
                    stages = list(target.parent.glob(f".{target.name}.af-restore.*"))
                    stage = stages[0] if stages else None
                    stage_prev = (stage / "previous") if (stage and (stage / "previous").exists()) else None
                    db_rel = "data/jellyfin.db" if filtered else "data/app.db"

                    if fault == "RAISE":
                        self.assertNotEqual(res.returncode, 0)
                        if point == "in_cleanup":
                            # Swap and retain already completed before in_cleanup.
                            self.assertEqual((target / db_rel).read_text(), "backup-db\n")
                            if filtered:
                                self._assert_tracked_survived(target, stage_prev, tracked, require_in_target=True)
                            if stage is not None:
                                self.assertFalse((stage / "RECOVERY").exists())
                        else:
                            # Exception inside critical section preserves stage, RECOVERY, and all live files.
                            self.assertEqual(len(stages), 1, f"{label}: stage must be preserved")
                            rec = stage / "RECOVERY"
                            self.assertTrue(rec.is_file(), f"{label}: RECOVERY must exist")
                            rec_text = rec.read_text()
                            self.assertIn(str(target), rec_text)
                            self.assertIn(str(bk / "state/0"), rec_text)
                            self.assertIn(str(target), res.stderr)
                            self.assertIn(str(stage / "previous"), res.stderr)
                            self._assert_tracked_survived(target, stage_prev, tracked, require_in_target=False)
                    else:
                        # Signals are blocked across the critical section so target is never split.
                        if stage is not None:
                            self.assertFalse(
                                (stage / "RECOVERY").exists(),
                                f"{label}: RECOVERY must be removed after critical section finishes",
                            )
                        if force_conflict:
                            # Revert completed cleanly: target is fully as before.
                            self.assertEqual((target / db_rel).read_text(), "live-db\n")
                            self._assert_tracked_survived(target, stage_prev, tracked, require_in_target=True)
                        else:
                            # Swap (and retain if filtered) completed cleanly: target is fully restored.
                            self.assertEqual((target / db_rel).read_text(), "backup-db\n")
                            if filtered:
                                self._assert_tracked_survived(target, stage_prev, tracked, require_in_target=True)
                            else:
                                # Unfiltered restore completed; live-only file is either cleaned or in leftover previous.
                                self.assertFalse((target / "data/live-only.txt").exists())

    def test_restore_that_cannot_move_live_tree_aside_leaves_no_stage(self):
        # Moving a directory to another parent needs write access to the directory itself, so
        # mode 0555 makes the first rename fail. As root the same happens on a mount point (EBUSY).
        if os.geteuid() == 0:
            self.skipTest("root bypasses directory permissions")
        for filter_name in (None, "media-server"):
            with self.subTest(filter=filter_name):
                target = self.root / f"var/lib/pinned-{filter_name or 'plain'}"
                (target / "cache").mkdir(parents=True)
                (target / "cache/art.bin").write_text("CACHE")
                (target / "live.db").write_text("LIVE")
                backup = self.backup_root / target.name
                backup.mkdir()
                (backup / "live.db").write_text("BACKUP")
                if filter_name:
                    (self.backup_root / f"{target.name}.af-filtered").write_text(f"{filter_name}\n")
                inode = target.stat().st_ino
                os.chmod(target, 0o555)
                try:
                    res = self._run_restore(backup, target)
                finally:
                    os.chmod(target, 0o755)
                self.assertEqual(res.returncode, 1, res.stderr)
                self.assertIn("Permission denied", res.stderr)
                self.assertNotIn("live data may still be in", res.stderr)
                self.assertEqual(target.stat().st_ino, inode)
                self.assertEqual((target / "live.db").read_text(), "LIVE")
                self.assertEqual((target / "cache/art.bin").read_text(), "CACHE")
                self.assertEqual(list(target.parent.glob(f".{target.name}.af-restore.*")), [])

    def _media_fixture(self, label, conflict=False):
        """Live jellyfin tree with two excluded payloads and a filtered snapshot of its older database."""
        jf = self.root / f"case-{label}/var/lib/jellyfin"
        payloads = {"cache/c.bin": None, "data/subtitles/s.srt": None}
        for rel in payloads:
            path = jf / rel
            path.parent.mkdir(parents=True)
            path.write_text(f"live {rel}\n")
            payloads[rel] = path.lstat().st_ino
        (jf / "data/jellyfin.db").write_text("old-db\n")
        bk = self.backup_root / f"bk-{label}"
        bk.mkdir(mode=0o700)
        self.assertEqual(self._run_state_script('snapshot_app_state "$1" "$2"', bk, jf).returncode, 0)
        if conflict:
            (bk / "state/0/data/subtitles").mkdir(parents=True)
        (jf / "data/jellyfin.db").write_text("new-db\n")
        return jf, bk, payloads

    def _assert_payloads(self, root, payloads):
        for rel, inode in payloads.items():
            self.assertEqual((root / rel).read_text(), f"live {rel}\n")
            self.assertEqual((root / rel).lstat().st_ino, inode)

    def test_rename_that_reports_an_error_but_happened_never_loses_payloads(self):
        """NFS can answer ENOENT for a rename it carried out. No such answer may drop live data."""
        # A filesystem may also go on showing the old state for a moment, at either end or both.
        # (destination name, snapshot conflict, state when the move is confirmed, state when it cannot be)
        for dst, conflict, confirmed, unclear in (
            ("cache", False, "restored", "untouched"),
            ("previous", False, "restored", "kept"),
            ("jellyfin", False, "restored", "kept"),
            ("failed-restored", True, "untouched", "kept"),
        ):
            for err in ("EIO", "ENOENT"):
                for mode, want in (("", confirmed), (":src", unclear), (":dst", unclear), (":src+dst", unclear)):
                    label = f"{dst}-{err}{mode.replace(':', '-').replace('+', '-')}"
                    with self.subTest(case=label):
                        jf, bk, payloads = self._media_fixture(label, conflict)
                        res = self._run_state_script(
                            'restore_app_state "$1"', bk, extra_env={"AF_TEST_RENAME_ERROR_AFTER": f"{dst}:{err}{mode}"}
                        )
                        stages = list(jf.parent.glob(".jellyfin.af-restore.*"))
                        if want == "kept":
                            self.assertNotEqual(res.returncode, 0, res.stderr)
                            self.assertEqual(len(stages), 1, res.stderr)
                            self.assertTrue((stages[0] / "RECOVERY").is_file())
                            self._assert_payloads(stages[0] / "previous", payloads)
                            self.assertEqual((stages[0] / "previous/data/jellyfin.db").read_text(), "new-db\n")
                            self.assertIn(f"{stages[0]}/previous", res.stderr)
                            continue
                        self.assertEqual(res.returncode == 0, want == "restored", res.stderr)
                        self.assertEqual(stages, [])
                        self._assert_payloads(jf, payloads)
                        self.assertEqual(
                            (jf / "data/jellyfin.db").read_text(), "old-db\n" if want == "restored" else "new-db\n"
                        )

    def test_filtered_snapshot_without_marker_is_not_restored(self):
        jf, bk, payloads = self._media_fixture("no-marker")
        (bk / "state/0.af-filtered").unlink()
        res = self._run_state_script('restore_app_state "$1"', bk)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("no filter marker", res.stderr)
        self._assert_payloads(jf, payloads)
        self.assertEqual((jf / "data/jellyfin.db").read_text(), "new-db\n")

    def test_leftover_warning_ignores_foreign_stages_and_survives_closed_stderr(self):
        jf, bk, payloads = self._media_fixture("leftover")
        stage = jf.parent / ".jellyfin.af-restore.0123456789ab"
        stage.mkdir()
        (stage / "RECOVERY").write_text("planted\n")
        # The helper only ever creates 0700 stages, so a looser one is not ours to vouch for.
        stage.chmod(0o755)
        res = self._run_state_script('restore_app_state "$1"', bk)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertNotIn("Found interrupted restore", res.stderr)
        stage.chmod(0o700)
        res = self._run_state_script('restore_app_state "$1"', bk)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn(f"Found interrupted restore staging directory for {jf} at {stage}", res.stderr)
        (jf / "data/jellyfin.db").write_text("new-db\n")
        res = self._run_state_script('restore_app_state "$1" 2>&-', bk)
        self.assertEqual(res.returncode, 0)
        self._assert_payloads(jf, payloads)
        self.assertEqual((jf / "data/jellyfin.db").read_text(), "old-db\n")

    def test_restore_sigkill_preserves_data_writes_recovery_and_warns_next_runs(self):
        """SIGKILL at every critical point leaves data intact with RECOVERY and warns on next restore & snapshot."""
        matrix = [
            (False, "after_previous", False),
            (False, "after_swap", False),
            (False, "in_cleanup", False),
            (True, "after_previous", False),
            (True, "after_swap", False),
            (True, "mid_retain", False),
            (True, "before_revert", True),
            (True, "mid_revert", True),
            (True, "in_cleanup", False),
        ]
        for filtered, point, force_conflict in matrix:
            label = f"{'filt' if filtered else 'unfilt'}-{point}"
            with self.subTest(case=label):
                case, target, bk, tracked = self._setup_interrupt_fixture(
                    f"kill-{label}", filtered, force_conflict=force_conflict
                )
                res = self._run_restore(
                    bk / "state/0",
                    target,
                    extra_env={"AF_TEST_RESTORE_SIGNAL_AT": f"{point}:KILL"},
                )
                self.assertNotEqual(res.returncode, 0)
                stages = list(target.parent.glob(f".{target.name}.af-restore.*"))
                if point == "in_cleanup":
                    db_rel = "data/jellyfin.db" if filtered else "data/app.db"
                    self.assertEqual((target / db_rel).read_text(), "backup-db\n")
                    if filtered:
                        self._assert_tracked_survived(target, None, tracked, require_in_target=True)
                    for st_dir in stages:
                        self.assertFalse((st_dir / "RECOVERY").exists())
                    continue

                self.assertEqual(len(stages), 1, f"{label}: stage must survive SIGKILL")
                stage = stages[0]
                rec = stage / "RECOVERY"
                self.assertTrue(rec.is_file(), f"{label}: RECOVERY must exist after SIGKILL")
                self.assertEqual(stat.S_IMODE(rec.lstat().st_mode), 0o600)
                rec_text = rec.read_text()
                self.assertIn(str(target), rec_text)
                self.assertIn(str(bk / "state/0"), rec_text)
                self.assertIn("previous", rec_text)
                stage_prev = stage / "previous"
                self._assert_tracked_survived(target, stage_prev, tracked, require_in_target=False)

                # Next snapshot of the same path must warn about leftover RECOVERY without deleting or failing.
                bk_next = self.backup_root / f"bk-next-snap-{label}"
                bk_next.mkdir(mode=0o700)
                snap_next = self._run_state_script('snapshot_app_state "$1" "$2"', bk_next, target)
                self.assertEqual(snap_next.returncode, 0, f"{label}: next snapshot must not fail: {snap_next.stderr}")
                self.assertIn(str(rec), snap_next.stderr)
                self.assertTrue(stage.is_dir() and rec.is_file(), f"{label}: snapshot must not delete leftover stage")

                # Next restore of the same path must also warn without deleting or failing because of leftovers.
                if force_conflict:
                    shutil.rmtree(bk / "state/0/data/trickplay")
                rest_next = self._run_restore(bk / "state/0", target)
                self.assertEqual(rest_next.returncode, 0, f"{label}: next restore must succeed: {rest_next.stderr}")
                self.assertIn(str(rec), rest_next.stderr)
                self.assertTrue(stage.is_dir() and rec.is_file(), f"{label}: restore must not delete leftover stage")

    def test_bash_signal_trap_wrapper_pgid_caller_traps_set_e_and_subshells(self):
        """Bash wrapper shields critical section from pgid SIGTERM, restores caller traps, and uses BASHPID."""
        helper_src = common_functions(*HELPERS)

        def spawn_and_signal(
            script_body,
            args,
            ready_file,
            target_pid_file=None,
            send_to_pgid=True,
            pause_ms=300,
            kill_pgid_on_bash_exit=False,
        ):
            full_script = (
                "set -euo pipefail\n"
                'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
                'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
                f"{helper_src}\n"
                f"{script_body}\n"
            )
            fd, spath = tempfile.mkstemp(prefix="af-sig-wrap-", suffix=".sh", dir="/var/tmp")
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as fh:
                    fh.write(full_script)
                env = self._clean_test_env(os.environ)
                env["TEST_ROOT"] = str(self.root)
                env["AF_TEST_RESTORE_PAUSE_AT"] = f"after_previous:{ready_file}:{pause_ms}"
                proc = subprocess.Popen(
                    ["bash", spath, *(str(a) for a in args)],
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                    env=env,
                    start_new_session=True,
                )
                deadline = time.monotonic() + 5.0
                while not ready_file.exists():
                    if proc.poll() is not None:
                        out, err = proc.communicate(timeout=5)
                        self.fail(f"Script exited early ({proc.returncode}) before pause: stdout={out!r} stderr={err!r}")
                    if time.monotonic() >= deadline:
                        os.killpg(proc.pid, signal.SIGKILL)
                        proc.wait(timeout=5)
                        self.fail("Timed out waiting for critical-section pause marker")
                    time.sleep(0.01)
                if send_to_pgid:
                    os.killpg(proc.pid, signal.SIGTERM)
                else:
                    sub_pid = int(target_pid_file.read_text().strip())
                    helper_pid = int(ready_file.read_text().strip())
                    os.kill(sub_pid, signal.SIGTERM)
                    os.kill(helper_pid, signal.SIGTERM)
                if kill_pgid_on_bash_exit:
                    proc.wait(timeout=10)
                    try:
                        os.killpg(proc.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                out, err = proc.communicate(timeout=10)
                return proc.returncode, out, err
            finally:
                try:
                    os.unlink(spath)
                except OSError:
                    pass

        # 1. Process-group SIGTERM after `trap - EXIT INT TERM` (matching cleanup_state_transaction).
        with self.subTest("pgid_sigterm_after_trap_reset"):
            case, target, bk, tracked = self._setup_interrupt_fixture("wrap-pgid", filtered=True)
            ready = case / "ready.pid"
            rc, out, err = spawn_and_signal(
                'trap - EXIT INT TERM\nsafe_restore_path_from_backup "$1" "$2"\necho SHOULD_NOT_RUN\n',
                [bk / "state/0", target],
                ready,
                kill_pgid_on_bash_exit=True,
            )
            self.assertEqual(rc, -signal.SIGTERM, f"bash must die from SIGTERM after restore; got rc={rc} err={err}")
            self.assertNotIn("SHOULD_NOT_RUN", out)
            self.assertEqual((target / "data/jellyfin.db").read_text(), "backup-db\n")
            self._assert_tracked_survived(target, None, tracked, require_in_target=True)
            for st_dir in target.parent.glob(".jellyfin.af-restore.*"):
                self.assertFalse((st_dir / "RECOVERY").exists())

        # 2. Caller with its own TERM trap: runs exactly once after restore, and trap remains installed.
        with self.subTest("caller_custom_term_trap_runs_once_and_restored"):
            case, target, bk, tracked = self._setup_interrupt_fixture("wrap-caller-trap", filtered=True)
            ready = case / "ready.pid"
            marker = case / "trap_count.txt"
            rc, out, err = spawn_and_signal(
                'count=0\n'
                'marker_file="$3"\n'
                'trap \'count=$((count + 1)); printf "%d\\n" "$count" > "$marker_file"\' TERM\n'
                'rc=0; safe_restore_path_from_backup "$1" "$2" || rc=$?\n'
                'printf "AFTER_TRAP=%s\\n" "$(trap -p TERM)"\n',
                [bk / "state/0", target, marker],
                ready,
            )
            self.assertEqual(rc, 0, f"caller-trapped script should return 0: {err}")
            self.assertEqual(marker.read_text().strip(), "1", "caller TERM trap must run exactly once")
            self.assertIn("AFTER_TRAP=trap -- 'count=$((count + 1))", out)
            self.assertEqual((target / "data/jellyfin.db").read_text(), "backup-db\n")
            self._assert_tracked_survived(target, None, tracked, require_in_target=True)

        # 3. Caller with `trap '' INT TERM` (like installpackage-owncast): SIG_IGN stays ignored.
        with self.subTest("caller_sig_ign_preserved"):
            case, target, bk, tracked = self._setup_interrupt_fixture("wrap-sig-ign", filtered=True)
            ready = case / "ready.pid"
            rc, out, err = spawn_and_signal(
                "trap '' INT TERM\n"
                'safe_restore_path_from_backup "$1" "$2"\n'
                'printf "AFTER_IGN=%s\\n" "$(trap -p TERM)"\n',
                [bk / "state/0", target],
                ready,
            )
            self.assertEqual(rc, 0, f"SIG_IGN caller must survive SIGTERM: {err}")
            self.assertIn("AFTER_IGN=trap -- '' SIGTERM", out)
            self.assertEqual((target / "data/jellyfin.db").read_text(), "backup-db\n")
            self._assert_tracked_survived(target, None, tracked, require_in_target=True)

        # 4. Subshell ( ) and command substitution $( ): kill targets $BASHPID, not outer $$.
        for kind in ("subshell", "cmdsubst"):
            with self.subTest(kind=kind):
                case, target, bk, tracked = self._setup_interrupt_fixture(f"wrap-{kind}", filtered=True)
                ready = case / "ready.pid"
                subpid = case / "sub.pid"
                if kind == "subshell":
                    body = (
                        'outer_term=0\n'
                        'trap \'outer_term=1\' TERM\n'
                        'sub_rc=0\n'
                        '( trap - EXIT INT TERM; printf "%s\\n" "$BASHPID" > "$3"; safe_restore_path_from_backup "$1" "$2"; echo INNER_AFTER ) || sub_rc=$?\n'
                        'printf "SUB_RC=%d OUTER_TERM=%d\\n" "$sub_rc" "$outer_term"\n'
                    )
                else:
                    body = (
                        'outer_term=0\n'
                        'trap \'outer_term=1\' TERM\n'
                        'sub_rc=0\n'
                        'out="$( trap - EXIT INT TERM; printf "%s\\n" "$BASHPID" > "$3"; safe_restore_path_from_backup "$1" "$2"; echo INNER_AFTER )" || sub_rc=$?\n'
                        'printf "SUB_RC=%d OUTER_TERM=%d OUT=%s\\n" "$sub_rc" "$outer_term" "$out"\n'
                    )
                rc, out, err = spawn_and_signal(
                    body, [bk / "state/0", target, subpid], ready, target_pid_file=subpid, send_to_pgid=False
                )
                self.assertEqual(rc, 0, f"{kind}: outer script must stay alive: {err}")
                self.assertIn("SUB_RC=143 OUTER_TERM=0", out, f"{kind}: must kill BASHPID not $$: out={out!r} err={err!r}")
                self.assertNotIn("INNER_AFTER", out)
                self.assertEqual((target / "data/jellyfin.db").read_text(), "backup-db\n")
                self._assert_tracked_survived(target, None, tracked, require_in_target=True)

        # 5. set -e with failing restore still restores caller's traps cleanly.
        with self.subTest("set_e_failing_restore_restores_caller_traps"):
            case = self.root / "wrap-fail-traps"
            bad_target = case / "var/lib/demoapp"
            bad_target.mkdir(parents=True)
            bad_bk = self.backup_root / "bk-wrap-fail"
            bad_bk.mkdir(mode=0o700)
            (bad_bk / "state").mkdir()
            (bad_bk / "state/0").mkdir()
            (bad_bk / "state/0.af-filtered").write_text("bogus-filter\n")
            script = (
                "set -euo pipefail\n"
                'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }\n'
                'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }\n'
                f"{helper_src}\n"
                'trap "echo CALLER_MARKER" TERM\n'
                'rc=0; safe_restore_path_from_backup "$1" "$2" || rc=$?\n'
                'printf "FAIL_RC=%d TRAP=%s\\n" "$rc" "$(trap -p TERM)"\n'
            )
            env = self._clean_test_env(os.environ)
            env["TEST_ROOT"] = str(self.root)
            res = self._exec_bash_script(script, bad_bk / "state/0", bad_target, env=env)
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("FAIL_RC=1 TRAP=trap -- 'echo CALLER_MARKER' SIGTERM", res.stdout)


if __name__ == "__main__":
    unittest.main()
