import json
import os
from pathlib import Path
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


    def test_version_file_copy_never_follows_a_link(self):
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

    def test_rclone_uploads_that_still_wait_are_never_forgotten(self):
        helper = common_functions("rclone_waiting_uploads") + '\nrclone_waiting_uploads "$@"'
        with tempfile.TemporaryDirectory() as temporary:
            cache = Path(temporary)
            about = {"sent.txt": '{"Dirty": false}', "waits.txt": '{"Dirty": true}', "damaged.txt": '{"Dir'}
            for name, text in about.items():
                for part, content in (("vfs", name), ("vfsMeta", text)):
                    path = cache / part / "remote" / "folder" / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(content)

            def waiting(*arguments):
                return subprocess.run(
                    ["bash", "-c", helper, "waiting", cache, *arguments],
                    capture_output=True, text=True, check=True, timeout=10,
                ).stdout

            def names(part):
                return sorted(path.name for path in (cache / part / "remote" / "folder").iterdir())

            self.assertEqual(waiting(), "2\n")
            self.assertEqual(names("vfs"), sorted(about))
            self.assertEqual(waiting("forget"), "2\n")
            for part in ("vfs", "vfsMeta"):
                self.assertEqual(names(part), ["damaged.txt", "waits.txt"])

    @unittest.skipUnless(os.geteuid() == 0, "compares root with another account")
    def test_rclone_finds_what_its_account_cannot_use(self):
        helper = common_functions("rclone_local_obstacles") + '\nrclone_local_obstacles nobody "$1"'
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            root.chmod(0o711)
            media, private, key = root / "media", root / "media/a/private", root / "key"
            for folder in (media, media / "a", media / "lost+found", private):
                folder.mkdir()
            (media / "a/film").write_text("film")
            key.write_text("key")
            os.chown(media, 65534, -1), os.chown(media / "a", 65534, -1)
            for path, mode in ((media, 0o755), (media / "a", 0o755), (media / "a/film", 0o644),
                               (media / "lost+found", 0o700), (private, 0o700), (key, 0o600)):
                path.chmod(mode)
            sections = {
                "remote": {"type": "union", "upstreams": f"files:media {root}/media/a:ro cloud:x"},
                "files": {"type": "alias", "remote": str(root)},
                "cloud": {"type": "sftp", "key_file": str(key)},
            }

            def obstacles(seconds):
                return subprocess.run(["bash", "-c", helper, "find", seconds], input=json.dumps(sections),
                                      capture_output=True, text=True, timeout=30)

            paths, command, _ = obstacles("20").stdout.splitlines()
            self.assertEqual(paths.split(), [str(private), str(key)])
            self.assertIn(f"setfacl -R -m u:nobody:rwX,d:u:nobody:rwX {private} && ", command)

            private.chmod(0o755), os.chown(private, 65534, -1), key.chmod(0o644)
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
