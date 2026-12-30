#!/usr/bin/env python3
"""Organizr: updates and removal keep what people added, and version 1 is never replaced."""

from __future__ import annotations

import re
import subprocess
import unittest

from test_tailremote_installer import STUBS, FakeHost

# In data/, in the folders that older versions used, and a database in a folder of its own.
ADDED = (
    "data/config/config.php", "data/userTabs/tab.png", "data/plugins/mine/plugin.php", "own/users.db",
    "own/backups/backup.zip", "saved/backup.zip", "notes.txt",
    "api/config/config.php", "api/db/old.db", "api/pages/custom/page.php", "api/v2/routes/custom/route.php",
    "api/plugins/plexLibraries/plugin.php", "plugins/images/userTabs/tab.png", "plugins/images/faviconCustom/icon.ico",
)

# What the web server keeps private, also in a folder that the owner chose, and what the page loads.
PRIVATE = (
    "data/config/config.php", "data/config/config.php.new", "data/org.db", "data/logs/organizr-2026-12-30.log",
    "data/plugins/mine/plugin.php", "data/plugins/mine/settings.json", "data/cache/cache.log",
    "api/config/config.php", "api/db/old.db", "own/users.db", "own/users.db-wal", "own/organizr.log",
    "own/organizrLoginLog.json", "saved/backup.zip",
)
LOADED = (
    "index.php", "api/v2/index.php", "js/custom.min.js", "docs/home/swagger-ui.js.gz",
    "plugins/images/organizr/logo.png", "data/userTabs/My Tab.PNG", "data/cache/poster.jpg",
    "data/favicon/site.webmanifest", "data/themes/mine/dark.new.css", "data/plugins/mine/main.js",
)
RULES = tuple(f"etc/apache2/conf-{kind}/aetherflow-organizr-private.conf" for kind in ("available", "enabled"))
SITE = """<VirtualHost *:443>
    ServerName organizr.test
    SSLEngine on
    DocumentRoot /var/www/organizr
</VirtualHost>
# my note
<VirtualHost {address}>
    DocumentRoot /var/www/organizr
    ProxyFCGISetEnvIf "true" !PATH_TRANSLATED
</VirtualHost>
"""


class OrganizrHost(FakeHost):
    app = "organizr"
    stubs = STUBS + r'''
git_stage_exact_revision() {
    cp -a "$FAKE_ROOT/state/upstream/${3:-v2}/." "$2"
    AF_STAGED_GIT_VERSION="$(git -C "$2" rev-parse HEAD)"
}
apache_app_enter_maintenance() { : > "$FAKE_ROOT/state/stopped"; }
apache_app_activate_vhost() { :; }
apache_app_quiesce_for_rollback() { :; }
apache_app_resume_after_rollback() { :; }
configure_apache_app_listener() { :; }
remove_apache_app_listener() { :; }
wait_for_apache_app_ready() { [[ ! -e "$FAKE_ROOT/state/start-fails" ]]; }
apache2ctl() { :; }
a2dissite() { :; }
'''

    def __init__(self, test):
        super().__init__(test)
        self.app_folder = self.path("var/www/organizr")
        self.write("state/accounts/www-data", f"{self.root}/var/www\n")
        self.flag("running")
        for folder in ("sites-available", "sites-enabled", "conf-available", "conf-enabled"):
            self.path(f"etc/apache2/{folder}").mkdir(parents=True)
        self.upstream("v2", {"index.php": "new", "api/config/default.php": "new",
                             "api/classes/organizr.class.php": "\tpublic $version = '2.1.5000';\n"})
        self.upstream("1.90", {"index.php": "version 1", "user.php": "version 1"})

    def upstream(self, name, files):
        for path, text in files.items():
            self.write(f"state/upstream/{name}/{path}", text)
        for command in (["init", "-q"], ["add", "."], ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "t"]):
            subprocess.run(["git", "-C", str(self.path(f"state/upstream/{name}")), *command], check=True)

    def add(self, path, text):
        self.write(f"var/www/organizr/{path}", text)

    def files(self):
        return {str(path.relative_to(self.app_folder)): path.read_text() for path in self.app_folder.rglob("*")
                if path.is_file() and ".git/" not in str(path)}


class OrganizrInstallerTests(unittest.TestCase):
    def run_host(self, host, action="install", **extra):
        return host.run(action, HOME=str(host.root), AF_ALLOW_TMPFS_SCRATCH="1", **extra)

    def ok(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def refused(self, host, message, **extra):
        before = host.files()
        result = self.run_host(host, "update", **extra)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(message, result.stderr)
        self.assertEqual(host.files(), before)
        self.assertFalse(host.path("state/stopped").exists())

    def test_update_failed_update_and_removal_keep_what_people_added(self):
        host = OrganizrHost(self)
        for path in ADDED:
            host.add(path, f"mine: {path}")
        host.add("data/config/config.php", f"<?php\nreturn [\n\t'dbLocation' => '{host.app_folder}//own/',\n"
                                           "\t'dbName' => 'users.db',\n"
                                           f"\t'backupLocation' => '{host.app_folder}/./saved',\n];")
        for path in ("index.php", "api/config/default.php", "api/classes/organizr.class.php"):
            host.add(path, "old")
        host.add(".af-version", "2.1.4000\n")  # some older installers recorded a number
        before = host.files()
        mine = {path: before[path] for path in ADDED}

        host.flag("start-fails")
        self.assertNotEqual(self.run_host(host, "update").returncode, 0)
        self.assertEqual(host.files(), before)

        host.flag("start-fails", on=False)
        self.ok(self.run_host(host, "update"))
        after = host.files()
        self.assertEqual({path: after.get(path) for path in ADDED}, mine)
        self.assertEqual([after["index.php"], after["api/config/default.php"]], ["new", "new"])
        self.assertRegex(after[".af-version"], r"\A[0-9a-f]{40}\n\Z")

        self.ok(self.run_host(host, "remove"))
        removed = host.files()
        self.assertEqual({path: removed.get(path) for path in ADDED}, mine)
        self.assertNotIn("index.php", removed)
        self.ok(self.run_host(host))
        again = host.files()
        self.assertEqual({path: again.get(path) for path in ADDED}, mine)

    def test_private_files_stay_private_and_the_owners_site_file_stays_the_same(self):
        host = OrganizrHost(self)
        host.add("index.php", "old")
        host.add("data/org.db", "mine")
        site = "etc/apache2/sites-available/organizr.conf"
        host.write(site, SITE.format(address="*:9000"))
        host.flag("start-fails")
        self.assertNotEqual(self.run_host(host, "update").returncode, 0)
        self.assertEqual(host.path(site).read_text(), SITE.format(address="*:9000"))
        self.assertEqual([host.path(path).is_file() for path in RULES], [False, False])

        host.flag("start-fails", on=False)
        for _ in range(2):
            self.ok(self.run_host(host, "update"))
            self.assertEqual(host.path(site).read_text(), SITE.format(address="127.0.0.1:8086"))
        rules = [
            [(bool(unless), re.compile(pattern, re.I if flag else 0))
             for unless, pattern, flag in re.findall(r"(! )?%\{REQUEST_FILENAME\} =~ m#(.+?)#(i?)", condition)]
            for condition in re.findall(r'^<If "(.+?)">$', host.path(RULES[1]).read_text(), re.M | re.S)
        ]
        refused = [path for path in PRIVATE + LOADED if any(all(
            bool(pattern.search(f"{host.app_folder}/{path}")) != unless for unless, pattern in rule) for rule in rules)]
        self.assertEqual(refused, list(PRIVATE))

        self.ok(self.run_host(host, "remove"))
        self.assertTrue(host.path(RULES[1]).is_file())
        self.ok(self.run_host(host, "remove", DELETE_DATA="true"))
        self.assertEqual([host.path(path).is_symlink() or host.path(path).exists() for path in RULES], [False, False])

    def test_update_keeps_a_linked_folder_unread_and_refuses_a_linked_api(self):
        host = OrganizrHost(self)
        private = host.path("srv/private")
        host.write("srv/private/config/key", "secret")
        host.add("index.php", "old")
        host.add("data/userTabs/tab.png", "mine")
        host.path("var/www/organizr/api").symlink_to(private)
        before = host.files()
        result = self.run_host(host, "update")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("api is a link", result.stderr)
        self.assertEqual(host.files(), before)
        self.assertTrue(host.path("var/www/organizr/api").is_symlink())

        host.path("var/www/organizr/api").unlink()
        host.path("var/www/organizr/api").mkdir()
        host.add("data/config/config.php", f"\t'dbLocation' => '{host.app_folder}/own/',\n\t'dbName' => 'users.db',\n")
        for link in ("api/config", "own"):
            path = host.path(f"var/www/organizr/{link}")
            path.symlink_to(private / "config")
            self.ok(self.run_host(host, "update"))
            self.assertEqual(path.readlink(), private / "config")
            path.unlink()
        self.assertEqual(host.files()["index.php"], "new")
        self.assertEqual(sorted(path.name for path in (private / "config").iterdir()), ["key"])

    def test_update_keeps_the_downloads_git_folder_apart(self):
        host = OrganizrHost(self)
        ran = host.path("state/ran")
        for folder, name, text in ((".git/", "config", f"[core]\n\tfsmonitor = touch {ran}\n"),
                                   (".git/hooks/", "post-checkout", f"#!/bin/sh\ntouch {ran}\n")):
            with self.subTest(name):
                host.add("index.php", "old")
                host.add(folder + name, text)
                host.path(f"var/www/organizr/{folder}{name}").chmod(0o755)
                host.add("data/config/config.php", f"\t'dbLocation' => '{host.app_folder}/{folder}',\n"
                                                   f"\t'dbName' => '{name}',\n")
                self.ok(self.run_host(host, "update"))
                self.assertFalse(ran.exists())
                self.assertEqual(host.files()["index.php"], "new")

    def test_version_1_and_2_never_replace_each_other(self):
        host = OrganizrHost(self)
        host.add("user.php", "version 1")
        kept = {"config/users.db": "mine", "config/config.php": "mine", "databaseLocation.ini.php": "mine"}
        for path, text in kept.items():
            host.add(path, text)
        self.refused(host, "Organizr 1 is in ")
        self.ok(self.run_host(host, "remove"))
        self.assertEqual(host.files(), kept)
        self.refused(host, "Organizr 1 is in ")

        self.ok(self.run_host(host, "remove", DELETE_DATA="true"))
        self.ok(self.run_host(host))
        host.path("state/stopped").unlink()
        self.refused(host, "not Organizr 2", AF_TARGET_VERSION="1.90")


if __name__ == "__main__":
    unittest.main()
