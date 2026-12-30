import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions


class MarketplaceHelperContractsTest(unittest.TestCase):

    def test_zip_members_are_checked_before_staging(self):
        helper = common_functions("af_extract_zip_archive") + '\naf_extract_zip_archive "$@"'
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            archive_path = root / "fixture.zip"
            destination = root / "staged"
            destination.mkdir()
            valid = zipfile.ZipInfo("app/tool")
            valid.create_system = 3
            valid.external_attr = (stat.S_IFREG | 0o4755) << 16
            linked = zipfile.ZipInfo("app/link")
            linked.create_system = 3
            linked.external_attr = (stat.S_IFLNK | 0o777) << 16
            for invalid in (linked, "../unmanaged.txt"):
                with self.subTest(member=invalid):
                    with zipfile.ZipFile(archive_path, "w") as bundle:
                        bundle.writestr(valid, b"fixture")
                        bundle.writestr(invalid, b"fixture")
                    result = subprocess.run(
                        ["bash", "-c", helper, "extract", archive_path, destination],
                        capture_output=True, text=True, timeout=10,
                    )
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertIn("disallowed ZIP entry", result.stderr)
                    self.assertEqual(list(destination.iterdir()), [])
                    self.assertFalse((root / "unmanaged.txt").exists())

            with zipfile.ZipFile(archive_path, "w") as bundle:
                bundle.writestr(valid, b"fixture")
            result = subprocess.run(
                ["bash", "-c", helper, "extract", archive_path, destination],
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            installed = destination / "app/tool"
            self.assertEqual(installed.read_bytes(), b"fixture")
            self.assertEqual(stat.S_IMODE(installed.stat().st_mode) & 0o4111, 0o111)


    def test_version_file_copy_never_follows_a_link_or_waits_for_a_pipe(self):
        helper = common_functions("copy_app_version_file") + '\ncopy_app_version_file "$@"'
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            version, private, copy = root / ".af-version", root / "private", root / "copy"
            private.write_text("not for the app")
            version.write_text("1.2.3\n")
            subprocess.run(["bash", "-c", helper, "copy", version, copy], check=True, timeout=10)
            self.assertEqual((copy.read_text(), stat.S_IMODE(copy.stat().st_mode)), ("1.2.3\n", 0o600))

            version.unlink()
            version.symlink_to(private)
            result = subprocess.run(["bash", "-c", helper, "copy", version, copy], timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertTrue(copy.is_symlink())

            version.unlink()
            os.mkfifo(version)
            result = subprocess.run(["timeout", "5", "bash", "-c", helper, "copy", version, copy])
            self.assertEqual(result.returncode, 1)

    def test_rclone_uploads_that_still_wait_are_never_forgotten(self):
        helpers = common_functions("rclone_config_python", "rclone_waiting_uploads", "rclone_cache_folders")
        about = {"sent.txt": '{"Dirty": false}', "waits.txt": '{"Dirty": true}', "damaged.txt": '{"Dir'}
        disk = {"type": "local"}
        for sections, mine, other in (
            ({"remote": {"type": "crypt", "remote": "disk:/srv"}, "disk": disk}, "remote", "disk/srv"),
            ({"remote": {"type": "alias", "remote": "/srv/media"}}, "local/srv/media", "local/srv/own"),
            ({"remote": {"type": "alias", "remote": "files:media"}, "disk": disk,
              "files": {"type": "alias", "remote": 'disk,nounc=true,encoding="Slash,Dot":/srv/'}},
             "disk{Ab_1-}/srv/media", "disk/srv/media2"),
        ):
            with self.subTest(mine), tempfile.TemporaryDirectory() as temporary:
                cache = Path(temporary)
                for folder in (mine, other):
                    for name, text in about.items():
                        for part, content in (("vfs", name), ("vfsMeta", text)):
                            path = cache / part / folder / name
                            path.parent.mkdir(parents=True, exist_ok=True)
                            path.write_text(content)

                def run(function, *arguments):
                    return subprocess.run(
                        ["bash", "-c", helpers + '\n"$@"', "run", function, cache, *arguments],
                        input=json.dumps(sections), capture_output=True, text=True, check=True, timeout=30,
                    ).stdout

                def names(part, folder):
                    return sorted(path.name for path in (cache / part / folder).iterdir())

                self.assertEqual(run("rclone_cache_folders"), f"{mine}\0")
                self.assertEqual(run("rclone_waiting_uploads", "", ""), "4\n")
                self.assertEqual(run("rclone_waiting_uploads", "forget", "", mine), "2\n")
                for part in ("vfs", "vfsMeta"):
                    self.assertEqual(names(part, mine), ["damaged.txt", "waits.txt"])
                    self.assertEqual(names(part, other), sorted(about))

                # "Can't look" must never read as "nothing waits". A file in its place stops root as well.
                (cache / "vfsMeta").rename(cache / "moved")
                self.assertEqual(run("rclone_waiting_uploads", "", ""), "0\n")
                (cache / "vfsMeta").write_text("")
                with self.assertRaises(subprocess.CalledProcessError):
                    run("rclone_waiting_uploads", "", "")

    @unittest.skipUnless(os.geteuid() == 0, "compares root with another account")
    def test_rclone_finds_what_its_account_cannot_use(self):
        helper = common_functions("rclone_config_python", "rclone_local_obstacles")
        helper += '\nrclone_local_obstacles nobody "$1"'
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            root.chmod(0o711)
            media, private, key = root / "media", root / "media/a/it's\n$(echo)", root / "key[1]"
            closed = root / "closed"
            for folder in (media, media / "a", media / "lost+found", private, closed, closed / "films"):
                folder.mkdir()
            (root / "link").symlink_to("closed/films")
            (media / "a/film").write_text("film")
            key.write_text("key")
            os.chown(media, 65534, -1), os.chown(media / "a", 65534, -1)
            for path, mode in ((media, 0o755), (media / "a", 0o755), (media / "a/film", 0o644),
                               (media / "lost+found", 0o700), (private, 0o700), (key, 0o600),
                               (closed, 0o700), (closed / "films", 0o755)):
                path.chmod(mode)
            sections = {
                "remote": {"type": "union", "upstreams": f"files:media {root}/media/a:ro {root}/link:ro cloud:x"},
                "files": {"type": "alias", "remote": f"disk,nounc=true:{root}"},
                "disk": {"type": "local"},
                "cloud": {"type": "sftp", "key_file": str(key)},
            }

            def obstacles(seconds):
                return subprocess.run(["bash", "-c", helper, "find", seconds], input=json.dumps(sections),
                                      capture_output=True, text=True, timeout=30)

            def words(line):
                return subprocess.run(["bash", "-c", f"printf '%s\\0' {line}"],
                                      capture_output=True, text=True, check=True, timeout=10).stdout.split("\0")[:-1]

            paths, command, _ = obstacles("20").stdout.splitlines()
            films = str(closed / "films")
            self.assertEqual(words(paths), [str(closed), str(private), films, str(key)])
            through, read_only, folder, *_, change_key = (words(part) for part in command.split(" && "))
            self.assertEqual(through, ["setfacl", "-m", "u:nobody:x", str(closed)])
            self.assertEqual(folder, ["setfacl", "-R", "-m", "u:nobody:rwX,d:u:nobody:rwX", str(private)])
            self.assertEqual(read_only, ["setfacl", "-R", "-m", "u:nobody:rX,d:u:nobody:rX", str(private), films])
            settings = subprocess.run(["sed", change_key[-2]], input=f"key_file = {key}\npubkey_file = {key}.pub\n",
                                      capture_output=True, text=True, check=True, timeout=10).stdout
            self.assertRegex(settings, rf"\Akey_file = /etc/rclone/copy-of-.*\npubkey_file = {re.escape(str(key))}\.pub\n\Z")

            private.chmod(0o755), os.chown(private, 65534, -1), key.chmod(0o644), closed.chmod(0o755)
            self.assertEqual((obstacles("20").returncode, obstacles("20").stdout), (0, ""))
            self.assertEqual(obstacles("0").returncode, 1)

    def test_rclone_takes_back_only_its_own_fuse_setting(self):
        for before in ("", "#user_allow_other\n", "mount_max = 10", "user_allow_other\n", " user_allow_other"):
            with self.subTest(before), tempfile.TemporaryDirectory() as temporary:
                config = Path(temporary) / "fuse.conf"
                config.write_text(before)
                helper = common_functions("rclone_fuse_setting").replace("/etc/fuse.conf", str(config))

                def setting(action):
                    subprocess.run(["bash", "-c", f"{helper}\nrclone_fuse_setting {action}"], check=True, timeout=10)
                    return config.read_text()

                added = setting("add")
                self.assertIn("user_allow_other", [line.strip() for line in added.splitlines()])
                self.assertEqual(setting("add"), added)
                self.assertEqual(setting("remove").rstrip("\n"), before.rstrip("\n"))

    def test_folder_copy_for_an_app_account_keeps_its_files_and_never_follows_a_linked_source(self):
        helper = common_functions("copy_folder_as_app_account") + """
set -euo pipefail
run_as_app_account() { echo "$1 $2" >&2; shift 2; "$@"; }
copy_folder_as_app_account app /home/app "$1" "$2" --skip-old-files
"""
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            old, private, data = root / "old", root / "private", root / "data"
            for folder in (old / "config/sub", private, data):
                folder.mkdir(parents=True)
            (old / "config/settings.json").write_text("old")
            (old / "config/sub/more.json").write_text("more")
            (private / "key").write_text("not for the app")
            (data / "settings.json").write_text("mine")
            result = subprocess.run(["bash", "-c", helper, "copy", old / "config", data],
                                    capture_output=True, text=True, timeout=10)
            self.assertEqual((result.returncode, result.stderr), (0, "app /home/app\n"))
            self.assertEqual((data / "settings.json").read_text(), "mine")
            self.assertEqual((data / "sub/more.json").read_text(), "more")

            (old / "linked").symlink_to(private)
            subprocess.run(["bash", "-c", helper, "copy", old / "linked", data], capture_output=True, timeout=10)
            self.assertEqual(sorted(path.name for path in data.iterdir()), ["settings.json", "sub"])

    def test_retained_app_data_is_written_by_the_app_account_and_by_root_only_without_one(self):
        helper = common_functions("retain_app_data_directory", "copy_folder_as_app_account") + """
set -euo pipefail
print_error() { echo "$1" >&2; }
id() { [[ "$2" == app ]]; }
run_as_app_account() { echo "$1: $3" >> "$CALLS"; shift 2; "$@"; }
retain_app_data_directory "$@"
"""
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for account, writes in (("app", ["app: chmod", "app: mkdir", "app: tar"]), ("gone", [])):
                with self.subTest(account=account):
                    old, new, calls = root / account / "old", root / account / "new", root / account / "calls"
                    (old / "sub").mkdir(parents=True)
                    (old / "sub/data.db").write_text("mine")
                    old.chmod(0o750)
                    calls.touch()

                    def retain():
                        return subprocess.run(["bash", "-c", helper, "retain", account, "/home/app", old, new],
                                              env={**os.environ, "CALLS": str(calls)}, capture_output=True, timeout=10)

                    self.assertEqual(retain().returncode, 0)
                    self.assertEqual(sorted(calls.read_text().splitlines()), writes)
                    self.assertEqual((new / "sub/data.db").read_text(), "mine")
                    self.assertEqual(stat.S_IMODE(new.stat().st_mode), 0o750)
                    self.assertIn(b"reconcile", retain().stderr)

    def test_paperless_static_files_reach_the_folder_in_its_settings_but_no_link(self):
        installer = (Path(__file__).resolve().parents[1] / "packages/package/install/installpackage-paperless-ngx").read_text()
        function = installer[installer.index("\ncopy_static_files() {"):installer.index("\nreport_progress 78")]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            app, web, private, settings = root / "paperless", root / "web", root / "private", root / "paperless.conf"
            for folder in (app / "static/admin", app / "src", web, private):
                folder.mkdir(parents=True)
            (app / "static/base.css").write_text("new")
            (app / "static/admin/admin.css").write_text("new")
            (web / "base.css").write_text("old")
            (web / "mine.txt").write_text("mine")
            script = common_functions("safe_config_python") + function.replace("/opt/paperless", str(app)).replace(
                "/etc/paperless.conf", str(settings)) + "\ncopy_static_files"

            def copy(setting):
                settings.write_text(f"PAPERLESS_STATICDIR={setting}\n")
                return subprocess.run(["bash", "-c", script], capture_output=True, timeout=10).returncode

            self.assertEqual(copy("../static"), 0)
            self.assertEqual(copy(f'"{web}" # served by nginx'), 0)
            self.assertEqual({path.relative_to(web).as_posix(): path.read_text() for path in web.rglob("*.*")},
                             {"base.css": "new", "admin/admin.css": "new", "mine.txt": "mine"})
            self.assertEqual(stat.S_IMODE((web / "admin").stat().st_mode), 0o755)

            shutil.rmtree(web / "admin")
            (web / "admin").symlink_to(private)
            self.assertNotEqual(copy(web), 0)
            self.assertEqual(list(private.iterdir()), [])

    def test_postgresql_restore_reads_private_backup_through_inherited_stdin(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            backup = root / "backup"
            backup.mkdir(mode=0o700)
            (backup / ".af-database-ready").write_text("invidious\n")
            database_sql = "DROP DATABASE invidious;\nCREATE DATABASE invidious;\n"
            (backup / "invidious.sql").write_text(database_sql)
            (backup / "invidious.sql").chmod(0o600)
            script = common_functions("restore_postgresql_database") + r'''
runuser() {
    if [[ "$*" == *" -f "* ]]; then
        [[ "${@: -1}" == "-" ]] || return 61
        cat > "$RESTORED_SQL"
    else
        cat >/dev/null
    fi
}
restore_postgresql_database "$DATABASE_BACKUP" invidious
'''
            restored = root / "restored.sql"
            result = subprocess.run(["bash", "-euc", script], capture_output=True, text=True, env={
                **os.environ, "DATABASE_BACKUP": str(backup), "RESTORED_SQL": str(restored),
                "LOGFILE": str(root / "restore.log"),
            })
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(restored.read_text(), database_sql)
            self.assertEqual(backup.stat().st_mode & 0o777, 0o700)
            self.assertEqual((backup / "invidious.sql").stat().st_mode & 0o777, 0o600)


if __name__ == "__main__":
    unittest.main()
