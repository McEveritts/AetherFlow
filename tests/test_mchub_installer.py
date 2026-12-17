"""McHub installer: provenance, Jellyfin/Seerr wiring, operator settings, rollback, and retention."""
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402

JELLYFIN_NETWORK_XML = (
    '﻿<?xml version="1.0" encoding="utf-8"?>\n'
    '<NetworkConfiguration xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">\n'
    "  <BaseUrl>{base}</BaseUrl>\n"
    "  <InternalHttpPort>{port}</InternalHttpPort>\n"
    "</NetworkConfiguration>\n"
)


class McHubInstallerTests(unittest.TestCase):
    # Reuse the catalog-wide lifecycle contract without re-running the whole matrix module.
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def setUp(self):
        self.fixture = InstallerFixture("mchub")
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
        for line in self.path("etc/mchub/mchub.env").read_text().splitlines():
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
        return self.path("opt/mchub/.af-version").read_text().strip()

    def commands(self):
        return [json.loads(line) for line in self.path("commands.jsonl").read_text().splitlines() if line.strip()]

    def local_jellyfin(self, port=8096, base=""):
        self.fixture.file("etc/jellyfin/network.xml", JELLYFIN_NETWORK_XML.format(port=port, base=base))

    def local_seerr(self, port=5055):
        self.fixture.file(
            "etc/systemd/system/jellyseerr.service",
            f"[Service]\nEnvironment=NODE_ENV=production\nEnvironment=PORT={port}\n",
        )

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("mchub")

    def test_fresh_install_layout_hardening_and_readiness(self):
        result = self.install()
        env = self.env()
        self.assertEqual(env["MCHUB_BIND"], "127.0.0.1:8099")
        self.assertEqual(env["MCHUB_DATA_DIR"], str(self.path("var/lib/mchub")))
        self.assertEqual(env["MCHUB_DIST_DIR"], str(self.path("opt/mchub/dist")))
        self.assertEqual(env["MCHUB_PUBLIC_URL"], "https://mchub.fixture.example")
        self.assertEqual(env["MCHUB_TRUST_PROXY"], "true")
        self.assertEqual(env["MCHUB_TRUSTED_PROXIES"], "127.0.0.0/8,::1/128")
        self.assertEqual(env["MCHUB_DEMO_MODE"], "false")
        self.assertEqual(env["MCHUB_UPDATE_MODE"], "managed")
        for absent in ("JELLYFIN_URL", "JELLYFIN_PUBLIC_URL", "JELLYSEERR_URL", "MCHUB_SESSION_SECRET"):
            self.assertNotIn(absent, env)

        for relative, mode in (
            ("etc/mchub", 0o750),
            ("var/lib/mchub", 0o700),
            ("etc/mchub/mchub.env", 0o640),
            ("opt/mchub", 0o755),
            ("opt/mchub/mchub-server", 0o755),
            ("opt/mchub/dist/index.html", 0o644),
            ("opt/mchub/.af-version", 0o644),
            ("etc/systemd/system/af-mchub.service", 0o644),
        ):
            self.assertEqual(self.path(relative).stat().st_mode & 0o777, mode, relative)

        unit = self.path("etc/systemd/system/af-mchub.service").read_text()
        for expected in (
            "User=mchub",
            "Group=mchub",
            f"WorkingDirectory={self.path('var/lib/mchub')}",
            f"EnvironmentFile={self.path('etc/mchub/mchub.env')}",
            f"ExecStart={self.path('opt/mchub/mchub-server')}",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "MemoryDenyWriteExecute=yes",
            "CapabilityBoundingSet=",
            "SystemCallFilter=@system-service",
            f"ReadWritePaths={self.path('var/lib/mchub')}",
        ):
            self.assertIn(expected, unit)

        self.assertEqual(self.receipt(), "2.1.0")
        self.assertTrue(self.fixture.lock.exists())

        downloads = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "/releases/download/" in arg]
        self.assertIn(
            "https://github.com/McEveritts/McHub/releases/download/v2.1.0/mchub-v2.1.0-linux-x86_64.tar.gz",
            downloads,
        )
        probes = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "127.0.0.1:8099" in arg]
        self.assertTrue(any(url.endswith("/api/hub/ready") for url in probes), probes)

        combined = result.stdout + result.stderr
        self.assertIn("No local Jellyfin was found: set JELLYFIN_URL", combined)

    def test_fresh_install_wires_local_jellyfin_and_seerr(self):
        self.local_jellyfin(port=8920, base="/jf")
        self.local_seerr(port=5056)
        result = self.install()
        env = self.env()
        self.assertEqual(env["JELLYFIN_URL"], "http://127.0.0.1:8920/jf")
        self.assertEqual(env["JELLYFIN_PUBLIC_URL"], "https://jellyfin.fixture.example")
        self.assertEqual(env["JELLYSEERR_URL"], "http://127.0.0.1:5056")
        self.assertIn("Members sign in with their Jellyfin accounts", result.stdout + result.stderr)

    def test_jellyfin_lock_without_network_xml_uses_default_port(self):
        self.fixture.file("install/.jellyfin.lock", "")
        self.fixture.file("install/.jellyseerr.lock", "")
        self.install()
        env = self.env()
        self.assertEqual(env["JELLYFIN_URL"], "http://127.0.0.1:8096")
        self.assertEqual(env["JELLYSEERR_URL"], "http://127.0.0.1:5055")

    def test_update_keeps_operator_settings_and_follows_local_jellyfin_port(self):
        self.local_jellyfin(port=8096)
        self.install(AF_FIXTURE_VERSION="2.1.0")
        env_file = self.path("etc/mchub/mchub.env")
        text = env_file.read_text()
        text = text.replace("MCHUB_PUBLIC_URL=https://mchub.fixture.example", "MCHUB_PUBLIC_URL=https://hub.example.test")
        text += (
            "# operator note\n"
            "JELLYFIN_API_KEY=operator-api-key\n"
            "JELLYSEERR_URL=https://requests.example.test\n"
            "MCHUB_TRUST_PROXY=false\n"
            "RUST_LOG=mchub_server=debug\n"
        )
        env_file.write_text(text)

        self.local_jellyfin(port=8097)
        self.install("update", AF_FIXTURE_VERSION="2.2.0")
        self.assertEqual(self.receipt(), "2.2.0")
        env = self.env()
        self.assertEqual(env["JELLYFIN_URL"], "http://127.0.0.1:8097")
        self.assertEqual(env["MCHUB_PUBLIC_URL"], "https://hub.example.test")
        self.assertEqual(env["JELLYFIN_API_KEY"], "operator-api-key")
        self.assertEqual(env["JELLYSEERR_URL"], "https://requests.example.test")
        self.assertEqual(env["MCHUB_TRUST_PROXY"], "false")
        self.assertEqual(env["RUST_LOG"], "mchub_server=debug")
        self.assertIn("# operator note", env_file.read_text())

    def test_explicit_overrides_and_ipv6_bind_survive_port_change(self):
        self.install(
            AF_BIND_ADDRESS="[::1]",
            AF_MCHUB_PUBLIC_URL="https://hub.example.test",
            AF_MCHUB_JELLYFIN_URL="https://jf.example.test",
            AF_MCHUB_JELLYFIN_PUBLIC_URL="https://watch.example.test",
            AF_MCHUB_JELLYSEERR_URL="http://10.0.0.5:5055",
        )
        self.install("reinstall", port=18099)
        env = self.env()
        self.assertEqual(env["MCHUB_BIND"], "[::1]:18099")
        self.assertEqual(env["MCHUB_PUBLIC_URL"], "https://hub.example.test")
        self.assertEqual(env["JELLYFIN_URL"], "https://jf.example.test")
        self.assertEqual(env["JELLYFIN_PUBLIC_URL"], "https://watch.example.test")
        self.assertEqual(env["JELLYSEERR_URL"], "http://10.0.0.5:5055")
        probes = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "[::1]:18099" in arg]
        self.assertTrue(any(url == "http://[::1]:18099/api/hub/ready" for url in probes), probes)

    def test_validation_and_verification_failures_do_not_clobber_or_write_lock(self):
        self.install(AF_FIXTURE_VERSION="2.1.0", AF_MCHUB_JELLYFIN_URL="https://jf.example.test")

        for port in (80, 70000):
            with self.subTest(port=port):
                failed = self.fixture.run("install", port=port)
                self.assertNotEqual(failed.returncode, 0)
                self.assertEqual(self.receipt(), "2.1.0")
                self.assertEqual(self.env()["JELLYFIN_URL"], "https://jf.example.test")

        for extra_env in (
            {"AF_MCHUB_PUBLIC_URL": "ftp://hub.example.test"},
            {"AF_MCHUB_PUBLIC_URL": "https://hub.example.test\nMCHUB_DEMO_MODE=true"},
            {"AF_MCHUB_JELLYFIN_URL": "https://user:pass@jf.example.test"},
            {"AF_MCHUB_JELLYFIN_URL": "https://jf.example.test/?api_key=leak"},
            {"AF_MCHUB_JELLYSEERR_URL": "https://seerr.example.test:99999"},
            {"AF_BIND_ADDRESS": "127.0.0.1;id"},
            {"AF_FIXTURE_FAILURE": "corrupt-checksum"},
            {"AF_FIXTURE_FAILURE": "checksum"},
            {"AF_FIXTURE_FAILURE": "archive"},
            {"AF_FIXTURE_FAILURE": "mchub-layout"},
        ):
            with self.subTest(extra_env=extra_env):
                failed = self.fixture.run("update", AF_FIXTURE_VERSION="2.2.0", **extra_env)
                self.assertNotEqual(failed.returncode, 0, extra_env)
                self.assertEqual(self.receipt(), "2.1.0")
                env = self.env()
                self.assertEqual(env["JELLYFIN_URL"], "https://jf.example.test")
                self.assertEqual(env["MCHUB_DEMO_MODE"], "false")
                self.assertTrue(self.path("opt/mchub/dist/index.html").is_file())

        with InstallerFixture("mchub") as fresh:
            env_file = fresh.root / "etc/mchub/mchub.env"
            env_file.parent.mkdir(parents=True, exist_ok=True)
            victim = fresh.root / "victim.txt"
            victim.write_text("untouched\n")
            env_file.symlink_to(victim)
            failed = fresh.run("install", AF_CERTBOT_SYNC_BIN=str(fresh.root / "missing-certbot-sync"))
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(fresh.lock.exists())
            self.assertEqual(victim.read_text(), "untouched\n")

        with InstallerFixture("mchub") as armhf_fx:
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
            self.assertIn("Unsupported architecture for McHub: armhf", failed.stderr + failed.stdout)
            self.assertFalse(armhf_fx.lock.exists())
            self.assertFalse((armhf_fx.root / "opt/mchub").exists())

    def test_arm64_hosts_fetch_the_aarch64_release(self):
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            dpkg_stub = directory / "dpkg"
            dpkg_stub.write_text(
                dpkg_stub.read_text().replace(
                    "print('amd64' if '--print-architecture' in arguments else '')",
                    "print('arm64' if '--print-architecture' in arguments else '')",
                    1,
                )
            )
        self.install()
        downloads = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "/releases/download/" in arg]
        self.assertIn(
            "https://github.com/McEveritts/McHub/releases/download/v2.1.0/mchub-v2.1.0-linux-aarch64.tar.gz",
            downloads,
        )

    def test_readiness_failure_on_update_restores_binary_receipt_env_and_database(self):
        self.install(AF_FIXTURE_VERSION="2.1.0", AF_MCHUB_JELLYFIN_URL="https://jf.example.test")
        database = self.path("var/lib/mchub/mchub.sqlite")
        database.write_text("schema-v1\n")
        original_env = self.path("etc/mchub/mchub.env").read_text()
        # Mark the running binary as the previous release so only the new one migrates the database.
        binary = self.path("opt/mchub/mchub-server")
        binary.write_bytes(b"previous-mchub-release\n")

        failed = self.fixture.run(
            "update",
            AF_FIXTURE_VERSION="2.2.0",
            AF_FIXTURE_FAILURE="readiness",
            AF_FIXTURE_MIGRATION_STATE="var/lib/mchub/mchub.sqlite",
            AF_FIXTURE_MIGRATION_RUNTIME="opt/mchub/mchub-server",
            AF_READINESS_ATTEMPTS="1",
            AF_MCHUB_JELLYFIN_URL="https://mutated.example.test",
        )
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("did not become ready", failed.stderr + failed.stdout)
        self.assertTrue(self.path("migration-writes.jsonl").is_file(), "the new release never migrated the database")
        self.assertEqual(self.receipt(), "2.1.0")
        self.assertEqual(binary.read_bytes(), b"previous-mchub-release\n")
        self.assertTrue(self.path("opt/mchub/dist/index.html").is_file())
        self.assertEqual(self.path("etc/mchub/mchub.env").read_text(), original_env)
        self.assertEqual(database.read_text(), "schema-v1\n")

    def test_uninstall_keeps_hub_data_and_purge_removes_only_mchub(self):
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            getent_stub = directory / "getent"
            getent_stub.write_text(
                getent_stub.read_text().replace(
                    "elif command == 'getent': sys.exit(2)",
                    "elif command == 'getent': sys.exit(0 if 'mchub' in arguments else 2)",
                    1,
                )
            )
        self.local_jellyfin(port=8096)
        jellyfin_xml = self.path("etc/jellyfin/network.xml").read_text()
        jellyfin_state = self.fixture.file("var/lib/jellyfin/data/library.db", "jellyfin-library\n")
        self.install()
        self.fixture.file("var/lib/mchub/mchub.sqlite", "community-history\n")
        self.fixture.file("var/lib/mchub/master.key", "key-bytes\n")
        with self.path("etc/mchub/mchub.env").open("a") as handle:
            handle.write("JELLYFIN_API_KEY=retained-key\n")

        removed = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse(self.path("opt/mchub").exists())
        self.assertFalse(self.path("etc/systemd/system/af-mchub.service").exists())
        self.assertEqual(self.path("var/lib/mchub/mchub.sqlite").read_text(), "community-history\n")
        self.assertTrue(self.path("var/lib/mchub/master.key").is_file())
        self.assertTrue(self.path("etc/mchub/mchub.env").is_file())
        self.assertEqual([cmd for cmd in self.commands() if cmd[:1] == ["userdel"]], [])

        self.install()
        self.assertEqual(self.env()["JELLYFIN_API_KEY"], "retained-key")
        self.assertEqual(self.path("var/lib/mchub/mchub.sqlite").read_text(), "community-history\n")

        purged = self.fixture.run("uninstall", DELETE_DATA="true")
        self.assertEqual(purged.returncode, 0, purged.stdout + purged.stderr)
        self.assertFalse(self.fixture.lock.exists())
        for relative in ("opt/mchub", "etc/mchub", "var/lib/mchub"):
            self.assertFalse(self.path(relative).exists(), relative)
        self.assertEqual(list(self.path("opt").glob("mchub.af-backup.*")), [])
        self.assertTrue([cmd for cmd in self.commands() if cmd[:2] == ["userdel", "mchub"]])
        self.assertEqual(self.path("etc/jellyfin/network.xml").read_text(), jellyfin_xml)
        self.assertEqual(jellyfin_state.read_text(), "jellyfin-library\n")


if __name__ == "__main__":
    unittest.main()
