"""Gitea Pages installer: provenance, secret hygiene, local Gitea integration, retention, and rollback."""
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


class GiteaPagesInstallerTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("gitea-pages")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        run = self.fixture.run
        missing_helper = str(self.root / "missing-certbot-sync")
        self.fixture.run = lambda action="install", port=None, **environment: run(
            action, port, **{"AF_CERTBOT_SYNC_BIN": missing_helper, **environment}
        )

    def path(self, relative):
        return self.root / relative

    def env(self):
        parsed = {}
        for line in self.path("etc/gitea-pages/gitea-pages.env").read_text().splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith("#") or "=" not in stripped:
                continue
            key, val = stripped.split("=", 1)
            parsed[key] = val
        return parsed

    def install(self, action="install", port=None, **environment):
        result = self.fixture.run(action, port=port, **environment)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def receipt(self):
        return self.path("opt/gitea-pages/.af-version").read_text().strip()

    def test_fresh_install_defaults_permissions_hardening_and_readiness(self):
        result = self.install()
        env = self.env()
        self.assertEqual(env["GITEA_PAGES_SERVER"], "http://127.0.0.1:3002")
        self.assertEqual(env["GITEA_PAGES_TOKEN"], "replace-with-gitea-read-repository-token")
        self.assertEqual(env["GITEA_PAGES_BRANCH"], "gh-pages")
        self.assertEqual(env["GITEA_PAGES_ADDR"], "127.0.0.1:3003")

        for relative, mode in (
            ("etc/gitea-pages", 0o750),
            ("var/lib/gitea-pages", 0o750),
            ("etc/gitea-pages/gitea-pages.env", 0o640),
            ("opt/gitea-pages", 0o755),
            ("opt/gitea-pages/gitea-pages", 0o755),
            ("etc/systemd/system/af-gitea-pages.service", 0o644),
        ):
            self.assertEqual(self.path(relative).stat().st_mode & 0o777, mode, relative)

        unit = self.path("etc/systemd/system/af-gitea-pages.service").read_text()
        for expected in (
            "User=gitea-pages",
            "Group=gitea-pages",
            f"EnvironmentFile={self.path('etc/gitea-pages/gitea-pages.env')}",
            f"ExecStart={self.path('opt/gitea-pages/gitea-pages')}",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "MemoryDenyWriteExecute=yes",
            "CapabilityBoundingSet=",
            f"ReadWritePaths={self.path('var/lib/gitea-pages')}",
        ):
            self.assertIn(expected, unit)

        self.assertEqual(self.receipt(), "2.1.0")
        self.assertTrue(self.fixture.lock.exists())

        commands = [json.loads(line) for line in self.path("commands.jsonl").read_text().splitlines() if line.strip()]
        curl_urls = [arg for cmd in commands if cmd and cmd[0] == "curl" for arg in cmd[1:] if "127.0.0.1:3003" in arg]
        self.assertTrue(any(url.endswith("/health") for url in curl_urls), curl_urls)
        self.assertFalse(any("/api/healthz" in url for url in curl_urls), curl_urls)

        combined = result.stdout + result.stderr + self.path("var/log/aetherflow/install-gitea-pages.log").read_text()
        self.assertIn("Set GITEA_PAGES_TOKEN in", combined)

    def test_fresh_install_autodetects_local_gitea_http_port(self):
        self.fixture.file(
            "etc/gitea/app.ini",
            "[server]\nHTTP_ADDR = 127.0.0.1\nHTTP_PORT = 3302\n",
        )
        self.install()
        self.assertEqual(self.env()["GITEA_PAGES_SERVER"], "http://127.0.0.1:3302")

    def test_explicit_overrides_and_secret_hygiene(self):
        secret_token = "gtp_secret_value_do_not_leak"
        result = self.install(
            AF_BIND_ADDRESS="127.0.0.2",
            AF_GITEA_PAGES_SERVER="https://git.example.test",
            AF_GITEA_PAGES_BRANCH="pages",
            AF_GITEA_PAGES_TOKEN=secret_token,
        )
        env = self.env()
        self.assertEqual(env["GITEA_PAGES_SERVER"], "https://git.example.test")
        self.assertEqual(env["GITEA_PAGES_BRANCH"], "pages")
        self.assertEqual(env["GITEA_PAGES_TOKEN"], secret_token)
        self.assertEqual(env["GITEA_PAGES_ADDR"], "127.0.0.2:3003")

        commands = self.path("commands.jsonl").read_text()
        logfile = self.path("var/log/aetherflow/install-gitea-pages.log").read_text()
        for sink_name, content in (
            ("commands.jsonl", commands),
            ("stdout", result.stdout),
            ("stderr", result.stderr),
            ("logfile", logfile),
        ):
            self.assertNotIn(secret_token, content, f"Token leaked into {sink_name}")
        self.assertNotIn("Set GITEA_PAGES_TOKEN in", result.stdout + result.stderr)

    def test_update_preserves_operator_config_and_custom_ipv6_bind(self):
        self.install(
            AF_FIXTURE_VERSION="2.1.0",
            AF_BIND_ADDRESS="[::1]",
            AF_GITEA_PAGES_SERVER="https://git.internal:3443",
            AF_GITEA_PAGES_BRANCH="docs-pages",
            AF_GITEA_PAGES_TOKEN="operator-retained-token",
        )
        self.install("update", AF_FIXTURE_VERSION="2.2.0")
        self.assertEqual(self.receipt(), "2.2.0")
        self.assertTrue(self.path("opt/gitea-pages/gitea-pages").is_file())
        env = self.env()
        self.assertEqual(env["GITEA_PAGES_SERVER"], "https://git.internal:3443")
        self.assertEqual(env["GITEA_PAGES_BRANCH"], "docs-pages")
        self.assertEqual(env["GITEA_PAGES_TOKEN"], "operator-retained-token")
        self.assertEqual(env["GITEA_PAGES_ADDR"], "[::1]:3003")

    def test_port_reassignment_preserves_bind_host_and_secret(self):
        self.install(
            AF_BIND_ADDRESS="127.0.0.2",
            AF_GITEA_PAGES_SERVER="https://git.internal:3443",
            AF_GITEA_PAGES_BRANCH="pages",
            AF_GITEA_PAGES_TOKEN="port-change-token",
        )
        self.install("reinstall", port=13003)
        env = self.env()
        self.assertEqual(env["GITEA_PAGES_ADDR"], "127.0.0.2:13003")
        self.assertEqual(env["GITEA_PAGES_SERVER"], "https://git.internal:3443")
        self.assertEqual(env["GITEA_PAGES_BRANCH"], "pages")
        self.assertEqual(env["GITEA_PAGES_TOKEN"], "port-change-token")

    def test_security_and_validation_failures_do_not_clobber_or_write_lock(self):
        self.install(AF_FIXTURE_VERSION="2.1.0", AF_GITEA_PAGES_TOKEN="stable-token")

        for port in (80, 70000):
            with self.subTest(port=port):
                failed = self.fixture.run("install", port=port)
                self.assertNotEqual(failed.returncode, 0)
                self.assertEqual(self.receipt(), "2.1.0")
                self.assertEqual(self.env()["GITEA_PAGES_TOKEN"], "stable-token")

        for extra_env in (
            {"AF_GITEA_PAGES_SERVER": "ftp://bad.example"},
            {"AF_GITEA_PAGES_SERVER": "https://git.example\nGITEA_PAGES_TOKEN=pwn"},
            {"AF_GITEA_PAGES_BRANCH": "../evil"},
            {"AF_GITEA_PAGES_BRANCH": "-bad"},
            {"AF_BIND_ADDRESS": "127.0.0.1;id"},
            {"AF_GITEA_PAGES_TOKEN": "bad\ntoken"},
            {"AF_FIXTURE_FAILURE": "corrupt-checksum"},
            {"AF_FIXTURE_FAILURE": "checksum"},
            {"AF_FIXTURE_FAILURE": "archive"},
        ):
            with self.subTest(extra_env=extra_env):
                failed = self.fixture.run("update", AF_FIXTURE_VERSION="2.2.0", **extra_env)
                self.assertNotEqual(failed.returncode, 0, extra_env)
                self.assertEqual(self.receipt(), "2.1.0")
                self.assertEqual(self.env()["GITEA_PAGES_TOKEN"], "stable-token")

        # Symlinked env target must fail cleanly without mutating the target.
        with InstallerFixture("gitea-pages") as fresh:
            env_file = fresh.root / "etc/gitea-pages/gitea-pages.env"
            env_file.parent.mkdir(parents=True, exist_ok=True)
            victim = fresh.root / "victim.txt"
            victim.write_text("untouched\n")
            env_file.symlink_to(victim)
            failed = fresh.run("install", AF_CERTBOT_SYNC_BIN=str(fresh.root / "missing-certbot-sync"))
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(fresh.lock.exists())
            self.assertEqual(victim.read_text(), "untouched\n")

        # Unsupported armhf architecture must fail early before download or lock creation.
        with InstallerFixture("gitea-pages") as armhf_fx:
            for directory in (armhf_fx.commands, armhf_fx.root / "usr/bin", armhf_fx.root / "usr/sbin"):
                dpkg_stub = directory / "dpkg"
                dpkg_stub.write_text(
                    dpkg_stub.read_text().replace(
                        "print('amd64' if '--print-architecture' in arguments else '')",
                        "print('armhf' if '--print-architecture' in arguments else '')",
                        1,
                    )
                )
            failed = armhf_fx.run("install", AF_CERTBOT_SYNC_BIN=str(armhf_fx.root / "missing-certbot-sync"))
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("Unsupported architecture for Gitea Pages: armhf", failed.stderr + failed.stdout)
            self.assertFalse(armhf_fx.lock.exists())

    def test_readiness_failure_on_update_rolls_back_binary_receipt_and_env(self):
        self.install(
            AF_FIXTURE_VERSION="2.1.0",
            AF_GITEA_PAGES_SERVER="https://git.internal:3443",
            AF_GITEA_PAGES_BRANCH="docs-pages",
            AF_GITEA_PAGES_TOKEN="rollback-token",
        )
        original_env = self.path("etc/gitea-pages/gitea-pages.env").read_text()

        failed = self.fixture.run(
            "update",
            AF_FIXTURE_VERSION="2.2.0",
            AF_FIXTURE_FAILURE="readiness",
            AF_READINESS_ATTEMPTS="1",
            AF_GITEA_PAGES_BRANCH="mutated-branch",
        )
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("did not become ready", failed.stderr + failed.stdout)
        self.assertEqual(self.receipt(), "2.1.0")
        self.assertTrue(self.path("opt/gitea-pages/gitea-pages").is_file())
        self.assertEqual(self.path("etc/gitea-pages/gitea-pages.env").read_text(), original_env)

    def test_uninstall_retention_and_explicit_purge_protect_gitea_data(self):
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            getent_stub = directory / "getent"
            getent_stub.write_text(
                getent_stub.read_text().replace(
                    "elif command == 'getent': sys.exit(2)",
                    "elif command == 'getent': sys.exit(0 if 'gitea-pages' in arguments else 2)",
                    1,
                )
            )
        self.install(AF_GITEA_PAGES_TOKEN="retained-token")
        self.fixture.file("var/lib/gitea-pages/cache.dat", "operator-state\n")
        gitea_ini = self.fixture.file("etc/gitea/app.ini", "[server]\nHTTP_PORT = 3002\n")
        gitea_sentinel = self.fixture.file("var/lib/gitea/sentinel", "gitea-repo-state\n")

        removed = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse(self.path("opt/gitea-pages").exists())
        self.assertFalse(self.path("etc/systemd/system/af-gitea-pages.service").exists())
        self.assertTrue(self.path("etc/gitea-pages/gitea-pages.env").is_file())
        self.assertTrue(self.path("var/lib/gitea-pages/cache.dat").is_file())
        userdel_calls = [
            json.loads(line)
            for line in self.path("commands.jsonl").read_text().splitlines()
            if line.strip() and json.loads(line)[:1] == ["userdel"]
        ]
        self.assertEqual(userdel_calls, [])

        # Reinstall preserves retained token and then explicit DELETE_DATA=true purges gitea-pages only.
        self.install()
        self.assertEqual(self.env()["GITEA_PAGES_TOKEN"], "retained-token")
        purged = self.fixture.run("uninstall", DELETE_DATA="true")
        self.assertEqual(purged.returncode, 0, purged.stdout + purged.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse(self.path("opt/gitea-pages").exists())
        self.assertFalse(self.path("etc/gitea-pages").exists())
        self.assertFalse(self.path("var/lib/gitea-pages").exists())
        self.assertEqual(list(self.path("opt").glob("gitea-pages.af-backup.*")), [])
        userdel_after = [
            json.loads(line)
            for line in self.path("commands.jsonl").read_text().splitlines()
            if line.strip() and json.loads(line)[:2] == ["userdel", "gitea-pages"]
        ]
        self.assertTrue(userdel_after, "Expected userdel gitea-pages during purge")
        self.assertEqual(gitea_ini.read_text(), "[server]\nHTTP_PORT = 3002\n")
        self.assertEqual(gitea_sentinel.read_text(), "gitea-repo-state\n")


if __name__ == "__main__":
    unittest.main()
