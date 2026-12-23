"""Unit tests for fd-relative safe_restore_path_from_backup."""
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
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


if __name__ == "__main__":
    unittest.main()
