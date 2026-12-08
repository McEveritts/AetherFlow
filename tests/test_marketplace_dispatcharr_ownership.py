"""Rebased Dispatcharr scripts with fake services, SQL, downloads and identities."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, common_functions, read_common_sh_source, replace_paths_once
from test_marketplace_dispatcharr import UPGRADE_MOCK
from test_marketplace_teardown import FAKE_COMMAND

COMMON_DIRECTORIES = ("logos", "recordings", "uploads", "m3us", "epgs", "plugins", "backups", "logs", "cache")
MARKER = ".aetherflow-data-owner"
SCRIPT_ROOT = ROOT


class DispatcharrOwnershipTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.data = self.root / "var/lib/dispatcharr"
        self.config = self.root / "etc/dispatcharr"
        self.link = self.root / "data"
        self.bin = self.root / "fake-bin"
        for directory in ("fake-bin", "opt/AetherFlow/packages", "etc/systemd/system", "var/log/aetherflow", "install", "upstream/frontend"):
            (self.root / directory).mkdir(parents=True)
        for relative in ("pyproject.toml", "manage.py", "frontend/package.json"):
            self.file("upstream/" + relative, "vendor fixture")
        mock = UPGRADE_MOCK.replace(
            'sys.exit(subprocess.run(["/usr/bin/git", *args]).returncode)',
            'if "ls-remote" in args:\n        print("a" * 40 + "\\trefs/tags/v0.33.0")\n    elif "rev-parse" in args:\n        print("a" * 40)\n    elif "clone" in args:\n        shutil.copytree(root / "upstream", pathlib.Path(args[-1]), dirs_exist_ok=True)',
        )
        mock = mock.replace('if args[:2] == ["-", "postgres"]:', 'if os.environ.get("FAIL_SQL") and os.environ["FAIL_SQL"] in args[-1]:\n        sys.exit(42)\n    if args[:2] == ["-", "postgres"]:')
        mock = mock.replace('"chown", "id", "useradd"):', '"chown", "id", "useradd", "getent", "userdel", "groupdel"):')
        for command in ("git", "python3.13", "su", "runuser", "npm", "systemctl", "curl", "sleep", "apt-get", "chown", "id", "useradd", "getent", "userdel", "groupdel"):
            self.file("fake-bin/" + command, mock).chmod(0o755)
        self.file("fake-bin/rm", FAKE_COMMAND).chmod(0o755)
        self.file("database", "old-schema")
        self.file("install/.dispatcharr.lock", "installed")
        self.file("opt/dispatcharr/old-code", "old-runtime")
        self.file("etc/dispatcharr/db_pass", "a" * 32)
        self.file("etc/dispatcharr/secret_key", "b" * 64)
        self.file("etc/dispatcharr/dispatcharr.env", "CUSTOM_SETTING=keep-me\nDISPATCHARR_PORT=19491\nDISPATCHARR_LOG_LEVEL=DEBUG\n")
        for unit in ("dispatcharr", "dispatcharr-celery", "dispatcharr-celerybeat"):
            self.file(f"etc/systemd/system/{unit}.service", "old-unit")
            self.file(f"active-{unit}.service", "active")
        common = """set -euo pipefail
require_root() { :; }
load_master_credentials() { MASTER_USER=admin; MASTER_PASS=testpass; }
log_info() { printf '%s\\n' "$*"; }
log_warn() { printf '%s\\n' "$*" >&2; }
log_error() { printf '%s\\n' "$*" >&2; }
print_error() { printf '%s\\n' "$*" >&2; }
report_progress() { printf '[PROGRESS:%s] %s\\n' "$1" "$2"; }
ensure_node() { :; }
write_lock() { touch "$TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; [[ -z "${AF_ARCHIVE_BACKUP:-}" ]] || rm -f "$AF_ARCHIVE_BACKUP/.af-archive-pending"; }
lock_path() { printf '%s/install/.%s.lock\\n' "$TEST_ROOT" "$1"; }
remove_lock() { rm -f "$TEST_ROOT/install/.$1.lock"; }
"""
        names = ("node_build", "queue_app_version", "commit_app_versions", "safe_restore_path_from_backup", "write_app_version", "git_stage_exact_revision", "safe_config_python", "validate_config_paths", "write_config_file", "purge_systemd_unit", "purge_system_user", "command_exists", "safe_rm_rf")
        source = read_common_sh_source()
        names += tuple(name for name in ("purge_systemd_units", "stop_systemd_unit", "systemd_unit_inactive", "backup_postgresql_database", "restore_postgresql_database") if f"\n{name}() " in source)
        common += self.rebase(common_functions(*names))
        self.file("opt/AetherFlow/packages/common.sh", common)

    def file(self, relative, body):
        target = self.root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(body)
        return target

    def rebase(self, source):
        return replace_paths_once(source, [(prefix, str(self.root) + prefix) for prefix in ("/opt/", "/var/", "/etc/", "/install", "/home/", "/data")])

    def run_script(self, action="install", **environment):
        source = (SCRIPT_ROOT / f"packages/package/{action}/{action}package-dispatcharr").read_text()
        script = self.file(f"{action}.sh", self.rebase(source))
        return subprocess.run(["bash", str(script)], env={
            **os.environ, "PATH": f"{self.bin}:{os.environ['PATH']}", "TEST_ROOT": str(self.root),
            "AF_TARGET_VERSION": "0.33.0", **environment,
        }, text=True, capture_output=True, timeout=30)

    def seed_owned(self, compatibility=False):
        self.file(f"var/lib/dispatcharr/{MARKER}", f"aetherflow-dispatcharr-data-v1:{self.data}\n").chmod(0o600)
        self.data.chmod(0o755)
        for directory in COMMON_DIRECTORIES:
            (self.data / directory).mkdir(exist_ok=True)
        if compatibility:
            self.link.symlink_to(self.data)

    def assert_success(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def assert_recovery(self):
        self.assertEqual((self.config / "db_pass").read_text().strip(), "a" * 32)
        self.assertEqual((self.config / "secret_key").read_text().strip(), "b" * 64)
        self.assertTrue((self.root / "install/.dispatcharr.lock").is_file())


    def test_nonempty_unmarked_directory_is_not_adopted(self):
        retained = self.file("var/lib/dispatcharr/logos/other-app/keep", "unowned bytes")
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(retained.read_bytes(), b"unowned bytes")
        self.assertFalse((self.data / MARKER).exists())
        self.assert_recovery()
        self.assertNotIn("ALTER USER", self.commands())

    def commands(self):
        log = self.root / "commands"
        return log.read_text() if log.exists() else ""


    def test_purge_never_traverses_nested_symlinks(self):
        self.seed_owned(compatibility=True)
        retained = self.file("foreign/nested/keep", "foreign bytes")
        (self.data / "uploads/foreign").symlink_to(retained.parent)
        self.assert_success(self.run_script("remove", DELETE_DATA="true"))
        self.assertEqual(retained.read_bytes(), b"foreign bytes")


    def test_symlink_marker_cannot_authorize_purge(self):
        self.seed_owned()
        marker = self.data / MARKER
        marker.rename(self.root / "foreign-marker")
        marker.symlink_to(self.root / "foreign-marker")
        self.assertNotEqual(self.run_script("remove", DELETE_DATA="true").returncode, 0)
        self.assert_recovery()
        self.assertTrue((self.root / "foreign-marker").is_file())


if __name__ == "__main__":
    unittest.main()
