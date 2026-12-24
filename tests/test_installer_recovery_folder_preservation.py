"""Node-RED and Tuwunel must keep the data an interrupted rollback left in .af-restore.* stages."""
from dataclasses import dataclass
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, common_functions, rebase_host_paths


NODERED_SOURCE = (ROOT / "packages/package/install/installpackage-nodered").read_text(encoding="utf-8")
TUWUNEL_SOURCE = (ROOT / "packages/package/install/installpackage-tuwunel").read_text(encoding="utf-8")
SUFFIX = "0123456789ab"


def shell_function(source, name):
    start = source.index(f"\n{name}() {{\n") + 1
    return source[start:source.index("\n}\n", start) + 3]


def between(source, first, last):
    start = source.index(first)
    return source[start:source.index(last, start)]


@dataclass(frozen=True)
class Installer:
    name: str
    targets: tuple
    settings: str
    sweep: str
    owner_check: tuple


NODERED = Installer(
    name="nodered",
    targets=(
        "/opt/nodered",
        "/opt/nodered-runtime",
        "/etc/nodered",
        "/var/lib/nodered",
        "/etc/systemd/system/af-nodered.service",
        "/etc/systemd/system/af-nodered.service.d",
    ),
    settings="\n".join((
        'PACKAGE_NAME="nodered"',
        'SERVICE_NAME="af-nodered"',
        *(line for line in NODERED_SOURCE.splitlines()
          if line.startswith(("NODE_RUNTIME_DIR=", "APP_DIR=", "DATA_DIR=", "CONFIG_DIR=", "UNIT_PATH=", "RUNTIME_PATHS="))),
        shell_function(NODERED_SOURCE, "sweep_nodered_restore_stages"),
    )),
    # The real call site, including the /opt/.nodered-stage.* cleanup that follows it.
    sweep=between(
        NODERED_SOURCE,
        "# Under the exclusive package lock, refuse to continue while an interrupted rollback",
        'if has_lock "$PACKAGE_NAME"; then\n    log_info "Updating or reinstalling Node-RED;',
    ),
    owner_check=("info.st_uid != os.geteuid()", "info.st_uid != os.geteuid() + 1"),
)
TUWUNEL = Installer(
    name="tuwunel",
    targets=(
        "/opt/tuwunel",
        "/etc/tuwunel",
        "/var/lib/tuwunel",
        "/etc/systemd/system/af-tuwunel.service",
    ),
    settings="\n".join((
        'ACTION="update"',
        'SERVICE_NAME="af-tuwunel"',
        "RUN_START_EPOCH=0",
        *(line for line in TUWUNEL_SOURCE.splitlines()
          if line.startswith(("APP_INSTALL_DIR=", "APP_DATA_DIR=", "APP_CONFIG_DIR=", "UNIT_PATH="))),
        shell_function(TUWUNEL_SOURCE, "sweep_tuwunel_restore_staging_dirs"),
    )),
    sweep="sweep_tuwunel_restore_staging_dirs || exit 1\n",
    owner_check=("expected_uid = 0 if is_root else os.geteuid()", "expected_uid = os.geteuid() + 1"),
)
INSTALLERS = (NODERED, TUWUNEL)


class RecoveryFolderPreservationTests(unittest.TestCase):
    def fresh_root(self):
        tmp = tempfile.TemporaryDirectory(prefix="af-recovery-stage-", dir="/var/tmp")
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        for directory in ("opt", "etc/systemd/system", "var/lib/tuwunel", "scratch", "victim"):
            (root / directory).mkdir(parents=True)
        (root / "victim/keep.txt").write_text("untouched\n")
        return root

    def run_bash(self, root, script, *args, **extra_env):
        env = {key: value for key, value in os.environ.items() if not key.startswith("AF_")}
        env.update(TMPDIR=str(root / "scratch"), AF_JOB_SCRATCH_ROOT=str(root / "scratch"), **extra_env)
        return subprocess.run(
            ["bash", "-s", "--", *map(str, args)], input=script, env=env, capture_output=True, text=True, timeout=60,
        )

    def sweep(self, installer, root, *, before="", settings=None):
        script = "\n".join((
            "set -euo pipefail",
            'log_info() { printf "[INFO] %s\\n" "$*"; }',
            'log_warn() { printf "[WARN] %s\\n" "$*" >&2; }',
            'print_warn() { printf "[WARN] %s\\n" "$*" >&2; }',
            'print_error() { printf "[ERROR] %s\\n" "$*" >&2; }',
            common_functions("safe_rm_rf"),
            rebase_host_paths(settings or installer.settings, root),
            before,
            rebase_host_paths(installer.sweep, root),
            "printf 'CONTINUED\\n'",
        ))
        return self.run_bash(root, script)

    def stage(self, root, target, suffix=SUFFIX):
        path = root / target.lstrip("/")
        stage = path.parent / f".{path.name}.af-restore.{suffix}"
        stage.mkdir(mode=0o700)
        return stage

    def assert_refused(self, result, *paths):
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertNotIn("CONTINUED", result.stdout)
        for path in paths:
            self.assertIn(str(path), result.stderr)

    def assert_continued(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("CONTINUED", result.stdout)

    def test_live_data_in_any_restore_stage_stops_the_run_before_anything_is_removed(self):
        for installer in INSTALLERS:
            for target in installer.targets:
                with self.subTest(installer=installer.name, target=target):
                    root = self.fresh_root()
                    stage = self.stage(root, target)
                    (stage / "RECOVERY").write_text("interrupted\n")
                    (stage / "previous").mkdir()
                    (stage / "previous/live.db").write_text("only copy\n")
                    empty = [self.stage(root, other, "ffffffffffff") for other in installer.targets]

                    self.assert_refused(self.sweep(installer, root), stage)

                    self.assertEqual((stage / "previous/live.db").read_text(), "only copy\n")
                    self.assertEqual((stage / "RECOVERY").read_text(), "interrupted\n")
                    self.assertTrue(all(path.is_dir() for path in empty))

    def test_every_blocked_stage_is_listed(self):
        for installer in INSTALLERS:
            with self.subTest(installer=installer.name):
                root = self.fresh_root()
                stages = [self.stage(root, target) for target in installer.targets]
                for stage in stages:
                    (stage / "previous").mkdir()
                    (stage / "previous/data").write_text("live\n")
                self.assert_refused(self.sweep(installer, root), *stages)
                self.assertTrue(all((stage / "previous/data").is_file() for stage in stages))

    def test_each_kind_of_recovery_payload_is_preserved(self):
        def tree(name):
            def build(stage):
                (stage / name).mkdir()
                (stage / name / "data").write_text("kept\n")
            return build

        def removal_with_note(stage):
            (stage / "RECOVERY").write_text("note\n")
            tree("remove")(stage)

        payloads = {
            "restored tree": tree("restored"),
            "failed-restored tree": tree("failed-restored"),
            "note only": lambda stage: (stage / "RECOVERY").write_text("note\n"),
            "previous is a file": lambda stage: (stage / "previous").write_text("unit file\n"),
            "previous is a symlink": lambda stage: (stage / "previous").symlink_to("/nonexistent"),
            "operator file": lambda stage: (stage / "notes from me.txt").write_text("keep\n"),
            "nested empty directories": lambda stage: (stage / "previous/uploads").mkdir(parents=True),
            "removal with a note": removal_with_note,
        }
        for installer in INSTALLERS:
            for label, build in payloads.items():
                with self.subTest(installer=installer.name, payload=label):
                    root = self.fresh_root()
                    stage = self.stage(root, f"/etc/{installer.name}")
                    build(stage)
                    before = sorted(str(path) for path in stage.rglob("*"))
                    self.assert_refused(self.sweep(installer, root), stage)
                    self.assertEqual(sorted(str(path) for path in stage.rglob("*")), before)

    @unittest.skipIf(os.geteuid() == 0, "root can read every directory")
    def test_unreadable_stage_is_treated_as_recovery_data(self):
        for installer in INSTALLERS:
            with self.subTest(installer=installer.name):
                root = self.fresh_root()
                stage = self.stage(root, f"/var/lib/{installer.name}")
                (stage / "previous").mkdir()
                (stage / "previous").chmod(0)
                self.addCleanup((stage / "previous").chmod, 0o700)
                self.assert_refused(self.sweep(installer, root), stage)
                self.assertTrue((stage / "previous").is_dir())

    def test_empty_and_already_decided_stages_are_swept(self):
        for installer in INSTALLERS:
            with self.subTest(installer=installer.name):
                root = self.fresh_root()
                stages = [self.stage(root, target) for target in installer.targets]
                (stages[0] / "previous").mkdir()
                (stages[0] / "restored").mkdir()
                # Rollback was deleting a path that did not exist before the update.
                (stages[1] / "remove").mkdir()
                (stages[1] / "remove/new-file").write_text("unwanted\n")
                (stages[1] / "remove/link").symlink_to(root / "victim")
                result = self.sweep(installer, root)
                self.assert_continued(result)
                for stage in stages:
                    self.assertFalse(os.path.lexists(stage))
                    self.assertIn(str(stage), result.stdout)
                self.assertEqual((root / "victim/keep.txt").read_text(), "untouched\n")

    def test_symlinks_and_unrelated_names_are_left_alone(self):
        for installer in INSTALLERS:
            with self.subTest(installer=installer.name):
                root = self.fresh_root()
                link = root / f"etc/.{installer.name}.af-restore.{SUFFIX}"
                link.symlink_to(root / "victim")
                regular = root / f"opt/.{installer.name}.af-restore.{SUFFIX}"
                regular.write_text("not a stage\n")
                others = [
                    root / f"etc/.other.af-restore.{SUFFIX}",
                    root / f"etc/{installer.name}.af-restore.{SUFFIX}",
                    root / f"etc/.{installer.name}.af-restore.abc",
                    root / f"etc/.{installer.name}.af-restore.{SUFFIX}.moved aside",
                ]
                for path in others:
                    path.mkdir()
                    (path / "data").write_text("keep\n")
                self.assert_continued(self.sweep(installer, root))
                self.assertTrue(link.is_symlink())
                self.assertEqual((root / "victim/keep.txt").read_text(), "untouched\n")
                self.assertEqual(regular.read_text(), "not a stage\n")
                self.assertTrue(all((path / "data").is_file() for path in others))

    def test_stage_owned_by_another_user_is_never_removed(self):
        for installer in INSTALLERS:
            with self.subTest(installer=installer.name):
                root = self.fresh_root()
                stage = self.stage(root, f"/etc/{installer.name}")
                self.assertEqual(installer.settings.count(installer.owner_check[0]), 1)
                self.assert_continued(self.sweep(
                    installer, root, settings=installer.settings.replace(*installer.owner_check),
                ))
                self.assertTrue(stage.is_dir())

    def test_symlinked_parent_directory_is_refused(self):
        for installer in INSTALLERS:
            with self.subTest(installer=installer.name):
                root = self.fresh_root()
                (root / "elsewhere").mkdir()
                (root / "opt").rmdir()
                (root / "opt").symlink_to(root / "elsewhere")
                stage = root / f"elsewhere/.{installer.name}.af-restore.{SUFFIX}"
                stage.mkdir()
                self.assert_refused(self.sweep(installer, root), root / "opt")
                self.assertTrue(stage.is_dir())

    def test_failed_inspection_is_refused(self):
        for installer in INSTALLERS:
            with self.subTest(installer=installer.name):
                root = self.fresh_root()
                stage = self.stage(root, f"/etc/{installer.name}")
                self.assert_refused(self.sweep(installer, root, before="python3() { return 3; }"))
                self.assertTrue(stage.is_dir())

    @unittest.skipIf(os.geteuid() == 0, "restore fault injection is disabled for root")
    def test_stage_left_by_a_killed_rollback_is_kept_until_the_operator_resolves_it(self):
        for installer in INSTALLERS:
            with self.subTest(installer=installer.name):
                root = self.fresh_root()
                live = root / "etc" / installer.name
                live.mkdir()
                (live / "config").write_text("live\n")
                backup = root / "backup"
                backup.mkdir()
                (backup / "config").write_text("backup\n")
                killed = self.run_bash(
                    root,
                    "\n".join((
                        "set -euo pipefail",
                        'print_warn() { printf "%s\\n" "$*" >&2; }',
                        'print_error() { printf "%s\\n" "$*" >&2; }',
                        common_functions("safe_restore_path_from_backup", "validate_config_paths", "safe_config_python"),
                        'safe_restore_path_from_backup "$1" "$2"',
                    )),
                    backup, live,
                    TEST_ROOT=str(root), AF_TEST_RESTORE_SIGNAL_AT="after_previous:KILL",
                )
                self.assertNotEqual(killed.returncode, 0)
                self.assertFalse(live.exists())
                (stage,) = (root / "etc").glob(f".{installer.name}.af-restore.*")

                self.assert_refused(self.sweep(installer, root), stage)
                self.assertEqual((stage / "previous/config").read_text(), "live\n")

                (stage / "previous").rename(live)
                stage.rename(root / "resolved")
                self.assert_continued(self.sweep(installer, root))
                self.assertEqual((live / "config").read_text(), "live\n")

    def test_tuwunel_database_stages_need_a_marker_and_no_payload(self):
        for parent in ("var/lib", "var/lib/tuwunel"):
            with self.subTest(parent=parent):
                root = self.fresh_root()
                marked, unmarked = (root / parent / f".tuwunel.af-db-restore.{name}" for name in ("marked", "unmarked"))
                for stage in (marked, unmarked):
                    (stage / "previous").mkdir(parents=True)
                    (stage / "restored").mkdir()
                (marked / ".af-db-restore-stage").write_text("af-tuwunel\n")
                result = self.sweep(TUWUNEL, root)
                self.assert_continued(result)
                self.assertFalse(marked.exists())
                self.assertTrue(unmarked.is_dir())
                self.assertIn(str(unmarked), result.stderr)

                (unmarked / "previous/CURRENT").write_text("MANIFEST-1\n")
                self.assert_refused(self.sweep(TUWUNEL, root), unmarked)
                self.assertTrue((unmarked / "previous/CURRENT").is_file())

    def test_nodered_unactivated_builds_are_swept_only_after_the_recovery_check(self):
        root = self.fresh_root()
        build = root / "opt/.nodered-stage.Ab12Cd"
        (build / "app").mkdir(parents=True)
        (build / "app/package.json").write_text("{}\n")
        link = root / "opt/.nodered-stage.link"
        link.symlink_to(root / "victim")
        stage = self.stage(root, "/var/lib/nodered")
        (stage / "previous").mkdir()
        (stage / "previous/flows.json").write_text("[]\n")

        self.assert_refused(self.sweep(NODERED, root), stage)
        self.assertTrue((build / "app/package.json").is_file())

        stage.rename(root / "resolved")
        self.assert_continued(self.sweep(NODERED, root))
        self.assertFalse(build.exists())
        self.assertTrue(link.is_symlink())
        self.assertEqual((root / "victim/keep.txt").read_text(), "untouched\n")

    def test_checks_run_before_packages_or_files_change(self):
        call = NODERED_SOURCE.index("\nsweep_nodered_restore_stages || exit 1\n")
        self.assertLess(NODERED_SOURCE.index('\nPACKAGE_LOCK_FD=""\n'), call)
        self.assertLess(call, NODERED_SOURCE.index("af_logged apt-get install"))
        self.assertLess(call, NODERED_SOURCE.index("\nRUNTIME_MUTATED=1\n"))
        call = TUWUNEL_SOURCE.index("\nsweep_tuwunel_restore_staging_dirs || exit 1\n")
        self.assertLess(call, TUWUNEL_SOURCE.index("\nprune_stale_backup_data_copies\n"))
        self.assertLess(call, TUWUNEL_SOURCE.index('\nstage_app_archive "$STAGE_DIR"'))


if __name__ == "__main__":
    unittest.main()
