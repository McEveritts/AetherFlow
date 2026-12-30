#!/usr/bin/env python3
"""Focused fixture regressions for shared Apache PHP application readiness and rollback."""

import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source


MOCK_HOST = r'''#!/usr/bin/python3 -B
import json, os, pathlib, sys

root = pathlib.Path(os.environ["AF_TEST_ROOT"])
command = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([command, *args]) + "\n")

if command == "systemctl":
    op = args[0] if args else ""
    units = [a.removesuffix(".service") for a in args[1:] if not a.startswith("-") and a != "--"]
    if op == "is-active":
        ok = all((root / f"active-{u}").exists() for u in units)
        sys.exit(0 if ok else 3)
    elif op == "show":
        unit = units[-1] if units else "apache2"
        is_up = (root / f"active-{unit}").exists()
        print("LoadState=loaded")
        print(f"ActiveState={'active' if is_up else 'inactive'}")
        print(f"MainPID={'1234' if is_up else '0'}")
        print("UnitFileState=enabled")
        sys.exit(0)
    elif op in ("start", "restart", "reload") or (op == "enable" and "--now" in args):
        for u in units:
            (root / f"active-{u}").touch()
    elif op == "stop":
        for u in units:
            (root / f"active-{u}").unlink(missing_ok=True)
    sys.exit(0)
elif command == "a2ensite":
    avail = root / "etc/apache2/sites-available"
    enabled = root / "etc/apache2/sites-enabled"
    enabled.mkdir(parents=True, exist_ok=True)
    for site in args:
        if site.startswith("-"):
            continue
        name = site if site.endswith(".conf") else f"{site}.conf"
        target = avail / name
        if not target.exists():
            sys.stderr.write(f"ERROR: Site {site} does not exist!\n")
            sys.exit(1)
        link = enabled / name
        if link.exists() or link.is_symlink():
            link.unlink()
        link.symlink_to(f"../sites-available/{name}")
    sys.exit(0)
elif command == "apache2ctl":
    if args and args[0] == "configtest":
        # Mirror real Apache: dangling symlinks in sites-enabled or conf-enabled fail configtest.
        for sub in ("etc/apache2/sites-enabled", "etc/apache2/conf-enabled"):
            d = root / sub
            if d.is_dir():
                for entry in d.iterdir():
                    if entry.is_symlink() and not entry.exists():
                        sys.stderr.write(f"apache2: Syntax error: dangling config link {entry}\n")
                        sys.exit(1)
    sys.exit(0)
elif command == "install":
    cleaned = []
    i = 0
    while i < len(args):
        if args[i] in ("-o", "-g"):
            i += 2
        else:
            cleaned.append(args[i])
            i += 1
    os.execv("/usr/bin/install", ["/usr/bin/install", *cleaned])
elif command in ("chown", "a2enmod", "a2dismod", "a2dissite", "sleep", "id", "getent"):
    sys.exit(0)
else:
    raise RuntimeError(f"Unexpected mock command: {command} {args}")
'''


class ApacheAppReadinessFixture:
    def __init__(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-apache-ready-")
        self.root = Path(self._tmp.name)
        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "opt/AetherFlow/logs",
            "var/log/aetherflow",
            "var/www",
            "var/lib/aetherflow/recovery",
            "etc/apache2/sites-available",
            "etc/apache2/sites-enabled",
            "etc/apache2/conf-available",
            "etc/apache2/conf-enabled",
            "etc/systemd/system",
            "srv",
            "install",
            "tmp",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        for cmd in (
            "systemctl", "a2ensite", "a2dissite", "a2enmod", "a2dismod",
            "apache2ctl", "install", "chown", "sleep", "id", "getent",
        ):
            p = self.root / "mock-bin" / cmd
            p.write_text(MOCK_HOST, encoding="utf-8")
            p.chmod(0o755)

        source = read_common_sh_source()
        names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        helpers = self.rebase(
            common_functions(*(n for n in names if n != "seed_jellyfin_master_user"))
        )
        overrides = r'''
set -euo pipefail
MASTER_USER="${MASTER_USER:-test-admin}"
MASTER_PASS="${MASTER_PASS:-test-password}"
LOCK_DIR="$AF_TEST_ROOT/install"
require_root() { :; }
load_master_credentials() { export MASTER_USER MASTER_PASS; }
log_info() { printf '%s\n' "$*" >> "${LOGFILE:-/dev/null}"; }
log_warn() { printf '%s\n' "$*" >> "${LOGFILE:-/dev/null}"; }
log_error() { printf '%s\n' "$*" >&2; }
print_error() { printf '%s\n' "$*" >&2; }
print_warn() { printf '%s\n' "$*" >&2; }
report_progress() { :; }
get_base_domain() { printf 'example.test\n'; }
write_lock() { touch "$AF_TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; }
lock_path() { printf '%s/install/.%s.lock\n' "$AF_TEST_ROOT" "$1"; }
remove_lock() { rm -f "$AF_TEST_ROOT/install/.$1.lock"; }
'''
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(
            helpers + "\n" + overrides, encoding="utf-8"
        )

    def cleanup(self):
        self._tmp.cleanup()

    def rebase(self, text: str) -> str:
        prefixes = (
            "/opt", "/var", "/etc", "/usr/local", "/srv", "/mnt",
            "/run", "/root", "/install", "/data", "/tmp", "/home",
        )
        pattern = re.compile(
            r"(?<![\w/.-])(" + "|".join(re.escape(p) for p in prefixes) + r")(?=/|[^\w.-]|$)"
        )
        return pattern.sub(lambda m: str(self.root) + m.group(0), text)

    def file(self, relative: str, content: str) -> Path:
        target = self.root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")
        return target

    def run_helper(self, snippet: str, extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        env = {
            **os.environ,
            "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
            "TMPDIR": str(self.root / "tmp"),
            "AF_TEST_ROOT": str(self.root),
            "AETHERFLOW_APACHE_ROOT": str(self.root / "etc/apache2"),
            "LOGFILE": str(self.root / "var/log/aetherflow/helper.log"),
        }
        if extra_env:
            env.update(extra_env)
        script = f'source "{self.root}/opt/AetherFlow/packages/common.sh"\n{snippet}\n'
        return subprocess.run(
            ["/bin/bash", "-euo", "pipefail", "-c", script],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=120,
        )


class ApacheAppReadinessTests(unittest.TestCase):
    def setUp(self):
        self.fx = ApacheAppReadinessFixture()
        self.addCleanup(self.fx.cleanup)

    def test_apache_app_readiness_target_resolves_vhost_config_and_rejects_symlink(self):
        self.fx.file(
            "etc/apache2/sites-available/rutorrent.conf",
            f"<VirtualHost 127.0.0.1:8087>\n"
            f"    DocumentRoot {self.fx.root}/var/www/rutorrent\n"
            f'    Alias /rutorrent "{self.fx.root}/var/www/rutorrent"\n'
            f"</VirtualHost>\n",
        )
        res = self.fx.run_helper("apache_app_readiness_target rutorrent 8087 /")
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(res.stdout.splitlines(), ["http://127.0.0.1:8087/", ""])

        self.fx.file(
            "etc/apache2/sites-available/organizr.conf",
            f"<VirtualHost *:18086>\n"
            f"    ServerName organizr.example.test\n"
            f"    DocumentRoot {self.fx.root}/var/www/html\n"
            f'    Alias /organizr "{self.fx.root}/var/www/organizr"\n'
            f"</VirtualHost>\n",
        )
        res = self.fx.run_helper("apache_app_readiness_target organizr 18086 /")
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(
            res.stdout.splitlines(),
            ["http://127.0.0.1:18086/organizr/", "organizr.example.test"],
        )

        self.fx.file(
            "etc/apache2/sites-available/nextcloud.conf",
            f"<VirtualHost [::1]:18088>\n"
            f"    SSLEngine on\n"
            f"    DocumentRoot {self.fx.root}/var/www/html\n"
            f'    Alias /nextcloud "{self.fx.root}/var/www/nextcloud/"\n'
            f"</VirtualHost>\n",
        )
        res = self.fx.run_helper("apache_app_readiness_target nextcloud 18088 /status.php")
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(res.stdout.splitlines(), ["https://[::1]:18088/nextcloud/status.php", ""])

        # Symlinked vhost conf must fail closed.
        real_target = self.fx.file("tmp/evil.conf", "<VirtualHost 127.0.0.1:8086>\n</VirtualHost>\n")
        sym = self.fx.root / "etc/apache2/sites-available/organizr.conf"
        sym.unlink()
        sym.symlink_to(real_target)
        res_sym = self.fx.run_helper("apache_app_readiness_target organizr 8086 /")
        self.assertNotEqual(res_sym.returncode, 0)

    def test_https_checks_name_the_site_and_connect_to_this_machine(self):
        (self.fx.root / "active-apache2").touch()
        site_link = self.fx.root / "etc/apache2/sites-enabled/nextcloud.conf"
        https = ["-k", "--connect-to ::127.0.0.1:443", " https://cloud.example.test:443/status.php"]
        certbot = "SSLCertificateFile /etc/letsencrypt/live/cloud/fullchain.pem"  # "SSLEngine on" is in a file it includes
        for port, tls, expected in (
            (443, "SSLEngine on", https),
            (443, certbot, https),
            (443, f"{certbot}\n    SSLEngine off", [" http://127.0.0.1:443/status.php"]),
            (8088, "", [" http://127.0.0.1:8088/status.php"]),
        ):
            self.fx.file("etc/apache2/sites-available/nextcloud.conf",
                         f"<VirtualHost *:{port}>\n    ServerName cloud.example.test\n    {tls}\n</VirtualHost>\n")
            site_link.unlink(missing_ok=True)
            site_link.symlink_to("../sites-available/nextcloud.conf")
            # The check after an update, then the one for the maintenance page, which answers with its own header.
            res = self.fx.run_helper(
                'curl() {\n'
                '    printf "%s\\n" "$*" >> "$AF_TEST_ROOT/request"\n'
                '    [[ "$*" =~ \\ -D\\ ([^ ]+) ]] || return 0\n'
                '    printf "X-AetherFlow-Maintenance: nextcloud\\n" > "${BASH_REMATCH[1]}"\n'
                '    printf 503\n'
                '}\n'
                ': > "$AF_TEST_ROOT/request"\n'
                "wait_for_apache_app_ready nextcloud 8088 /status.php 1\n"
                'apache_app_enter_maintenance nextcloud 8088 /status.php "$AF_TEST_ROOT/backup"\n'
                'printf "%s\\n" "$AF_APACHE_QUIESCE_MODE"')
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("maintenance", res.stdout.splitlines())
            requests = (self.fx.root / "request").read_text(encoding="utf-8").splitlines()
            self.assertEqual(len(requests), 2)
            for request in requests:
                for text in ("-H Host: cloud.example.test", *expected):
                    self.assertIn(text, request)


class ApacheOwnerSectionTests(unittest.TestCase):
    def test_updates_change_only_the_apps_own_section(self):
        def section(address, app, extra=""):
            return (f"<VirtualHost {address}>\n    DocumentRoot /var/www/{app}\n{extra}    <Directory /var/www/{app}>\n"
                    "        AuthType Basic\n        AuthUserFile /etc/apache2/AetherFlow/rutorrent.htpasswd\n"
                    "        Require valid-user\n    </Directory>\n</VirtualHost>\n")

        for app, port, prefix, added in (
            ("nextcloud", 8088, "NC", ["ProxyFCGISetEnvIf"]),
            ("organizr", 8086, "ORG", ["ProxyFCGISetEnvIf"]),
            ("rutorrent", 8087, "RUT", ["Require local", "rutorrent-proxy-token.conf"]),
            ("bookstack", 8093, "BS", ["ProxyFCGISetEnvIf", "/public/uploads>", "/public/uploads/*>", "<LocationMatch"]),
        ):
            fx = ApacheAppReadinessFixture()
            self.addCleanup(fx.cleanup)
            installer = (ROOT / "packages/package/install" / f"installpackage-{app}").read_text(encoding="utf-8")
            edit = re.search(rf"^ +safe_config_python \S+/{app}\.conf .*?^{prefix}_VHOST_PYEOF$", installer, re.M | re.S)[0]

            def update(site):
                path = fx.file(f"etc/apache2/sites-available/{app}.conf", fx.rebase(site))
                result = fx.run_helper(f"APP_PORT={port} {prefix}_VHOST_HOST=127.0.0.1 BS_FPM_HANDLER_LINE=\n"
                                       f"RUT_TOKEN_CONF=/etc/aetherflow/rutorrent-proxy-token.conf\n{fx.rebase(edit)}")
                self.assertEqual(result.returncode, 0, result.stderr)
                return path.read_text(encoding="utf-8")

            ours = section(f"127.0.0.1:{port}", app)
            updated = update(ours)
            for text in (f"<VirtualHost 127.0.0.1:{port}>", *added):
                self.assertIn(text, updated)
            https = section("*:443", app, "    SSLEngine on\n")
            redirect = f"<VirtualHost *:80>\n    Redirect permanent / https://{app}.example.test/\n</VirtualHost>\n"
            moved = section(f"127.0.0.1:{port}", app, "    SSLEngine on\n")  # what an earlier version did to such a section
            for name, before, own, after in (
                ("HTTPS first", f"# mine\n{https}\n", ours, ""),
                ("HTTPS last", "", ours, f"\n{https}"),
                ("redirect first, new port", redirect, ours.replace(f":{port}", ":9000"), https),
                ("both on the app's port", moved, ours, ""),
            ):
                with self.subTest(app=app, case=name):
                    self.assertEqual(update(before + own + after), fx.rebase(before) + updated + fx.rebase(after))
            with self.subTest(app=app, case="only HTTPS"):  # keeps its address, and in ruTorrent also its sign-in
                only = redirect + ours.replace(f":{port}>", ":443>")
                changed = fx.rebase(redirect) + updated.replace(f":{port}>", ":443>")
                self.assertEqual(update(only), fx.rebase(only) if app == "rutorrent" else changed)


class ApachePerAppQuiescenceTests(unittest.TestCase):
    def setUp(self):
        self.fx = ApacheAppReadinessFixture()
        self.addCleanup(self.fx.cleanup)

    def test_per_app_quiescence_handles_alias_vhost_external_exposure_fallback_and_symlink_rejection(self):
        # 1. Custom vhost with ServerName + DocumentRoot /var/www/html + Alias /organizr
        self.fx.file(
            "etc/apache2/sites-available/organizr.conf",
            f"<VirtualHost *:18086>\n"
            f"    ServerName organizr.example.test\n"
            f"    ServerAlias org.example.test\n"
            f"    DocumentRoot {self.fx.root}/var/www/html\n"
            f'    Alias /organizr "{self.fx.root}/var/www/organizr"\n'
            f"</VirtualHost>\n",
        )
        site_link = self.fx.root / "etc/apache2/sites-enabled/organizr.conf"
        site_link.symlink_to("../sites-available/organizr.conf")
        # An unrelated vhost with DocumentRoot /var/www/other must NOT block per-app quiescence.
        self.fx.file(
            "etc/apache2/sites-available/other.conf",
            f"<VirtualHost 127.0.0.1:18090>\n"
            f"    DocumentRoot {self.fx.root}/var/www/other\n"
            f"</VirtualHost>\n",
        )
        (self.fx.root / "etc/apache2/sites-enabled/other.conf").symlink_to("../sites-available/other.conf")

        res = self.fx.run_helper("apache_app_prepare_maintenance_vhost organizr 18086 /")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        lines = res.stdout.splitlines()
        self.assertIn("MODE=maintenance", lines)
        self.assertIn("HAS_SITE=1", lines)
        self.assertIn("PROBE=http://127.0.0.1:18086/organizr/\torganizr.example.test", lines)
        maint_text = (self.fx.root / "etc/apache2/sites-available/aetherflow-organizr-maintenance.conf").read_text()
        self.assertIn("ServerName organizr.example.test", maint_text)
        self.assertIn("ServerAlias org.example.test", maint_text)
        self.assertIn("RedirectMatch 503 ^", maint_text)
        self.assertIn('X-AetherFlow-Maintenance "organizr"', maint_text)
        self.assertNotIn("DocumentRoot", maint_text)
        self.assertNotIn("Alias /organizr", maint_text)

        # 2. External shared vhost aliasing /srv/rutorrent forces safe fallback and never mutates the unrelated vhost.
        self.fx.file(
            "etc/apache2/sites-available/rutorrent.conf",
            f"<VirtualHost 127.0.0.1:18087>\n"
            f"    DocumentRoot {self.fx.root}/var/www/rutorrent\n"
            f"</VirtualHost>\n",
        )
        (self.fx.root / "etc/apache2/sites-enabled/rutorrent.conf").symlink_to("../sites-available/rutorrent.conf")
        shared_seedbox = self.fx.file(
            "etc/apache2/sites-enabled/aliases-seedbox.conf",
            f'Alias /rutorrent "{self.fx.root}/srv/rutorrent"\n',
        )
        (self.fx.root / "active-apache2").touch()
        backup_dir = self.fx.root / "var/backups/aetherflow-recovery/fallback-test"
        backup_dir.mkdir(parents=True, exist_ok=True)
        res_ext = self.fx.run_helper(
            f'apache_app_enter_maintenance rutorrent 18087 / "{backup_dir}"\n'
            f'printf "MODE=%s STOPPED=%s\\n" "$AF_APACHE_QUIESCE_MODE" "${{APACHE_STOPPED:-false}}"'
        )
        self.assertEqual(res_ext.returncode, 0, res_ext.stdout + res_ext.stderr)
        self.assertIn("MODE=stopped STOPPED=true", res_ext.stdout)
        self.assertIn("aliases-seedbox.conf", res_ext.stderr)
        self.assertEqual(shared_seedbox.read_text(), f'Alias /rutorrent "{self.fx.root}/srv/rutorrent"\n')
        self.assertFalse((self.fx.root / "active-apache2").exists())
        shared_seedbox.unlink()

        # 3. Symlinked sites-available/<app>.conf or escaping sites-enabled/<app>.conf fails closed (no fallback bypass).
        evil = self.fx.file("tmp/evil-vhost.conf", "<VirtualHost 127.0.0.1:18086>\n</VirtualHost>\n")
        site_link.unlink()
        site_link.symlink_to(evil)
        (self.fx.root / "active-apache2").touch()
        res_sym = self.fx.run_helper(
            f'apache_app_enter_maintenance organizr 18086 / "{backup_dir}"'
        )
        self.assertNotEqual(res_sym.returncode, 0)
        self.assertTrue((self.fx.root / "active-apache2").exists())

        # 4. Legacy conf-enabled/<app>.conf alias is detached during maintenance and restored on activation.
        site_link.unlink()
        legacy_conf = self.fx.file(
            "etc/apache2/conf-enabled/organizr.conf",
            f'Alias /organizr "{self.fx.root}/var/www/organizr"\n',
        )
        legacy_backup = self.fx.root / "var/backups/aetherflow-recovery/legacy-conf-test"
        legacy_backup.mkdir(parents=True, exist_ok=True)
        res_legacy = self.fx.run_helper(
            f'apache_app_enter_maintenance organizr 18086 / "{legacy_backup}"\n'
            f'test ! -e "{legacy_conf}"\n'
            f'printf "QUIESCE=%s\\n" "$AF_APACHE_QUIESCE_MODE"\n'
            f'apache_app_resume_after_rollback organizr "{legacy_backup}"\n'
            f'test -f "{legacy_conf}"\n'
        )
        self.assertEqual(res_legacy.returncode, 0, res_legacy.stdout + res_legacy.stderr)
        self.assertIn("QUIESCE=maintenance", res_legacy.stdout)
        self.assertEqual(legacy_conf.read_text(), f'Alias /organizr "{self.fx.root}/var/www/organizr"\n')


if __name__ == "__main__":
    unittest.main()
