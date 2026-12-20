"""UpSnap installer: provenance, SQLite superuser seeding, sandbox exception, rollback, and purge."""
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


ROOT = Path(__file__).resolve().parents[1]


class UpSnapInstallerTests(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def setUp(self):
        self.fixture = InstallerFixture("upsnap")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        run = self.fixture.run
        missing_helper = str(self.root / "missing-certbot-sync")
        self.fixture.run = lambda action="install", port=None, **environment: run(
            action, port, **{"AF_CERTBOT_SYNC_BIN": missing_helper, **environment}
        )

    def path(self, relative):
        return self.root / relative

    def env_text(self):
        return self.path("etc/upsnap/upsnap.env").read_text(encoding="utf-8")

    def install(self, action="install", port=None, **environment):
        result = self.fixture.run(action, port=port, **environment)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def receipt(self):
        return self.path("opt/upsnap/.af-version").read_text(encoding="utf-8").strip()

    def commands(self):
        return [
            json.loads(line)
            for line in self.path("commands.jsonl").read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def superusers(self):
        conn = sqlite3.connect(self.path("var/lib/upsnap/pb_data/data.db"))
        try:
            return conn.execute(
                "SELECT id, email, emailVisibility, password, tokenKey, verified FROM _superusers"
            ).fetchall()
        finally:
            conn.close()

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("upsnap")

    def test_fresh_install_layout_modes_hardening_sqlite_seed_and_readiness(self):
        secret_pass = "SuperSecretUpSnapPass99!"
        result = self.install(AF_CONFIG_PASS=secret_pass)
        env_file = self.env_text()
        self.assertRegex(env_file, r"(?m)^UPSNAP_HTTP_LISTEN=127\.0\.0\.1:8100$")
        self.assertRegex(env_file, r"(?m)^UPSNAP_LOG_LEVEL=INFO$")
        for forbidden in ("UPSNAP_INTERVAL=", "UPSNAP_SCAN_RANGE=", "UPSNAP_WEBSITE_TITLE="):
            self.assertNotIn(forbidden, env_file)

        for relative, mode in (
            ("etc/upsnap", 0o750),
            ("etc/upsnap/upsnap.env", 0o640),
            ("var/lib/upsnap", 0o750),
            ("var/lib/upsnap/pb_data", 0o750),
            ("var/lib/upsnap/.config", 0o750),
            ("opt/upsnap", 0o755),
            ("opt/upsnap/upsnap", 0o755),
            ("opt/upsnap/.af-version", 0o644),
            ("etc/systemd/system/af-upsnap.service", 0o644),
        ):
            self.assertEqual(self.path(relative).stat().st_mode & 0o777, mode, relative)

        unit = self.path("etc/systemd/system/af-upsnap.service").read_text(encoding="utf-8")
        for expected in (
            "User=upsnap",
            "Group=upsnap",
            f"WorkingDirectory={self.path('var/lib/upsnap')}",
            f"Environment=HOME={self.path('var/lib/upsnap')}",
            f"Environment=XDG_CONFIG_HOME={self.path('var/lib/upsnap/.config')}",
            f"EnvironmentFile={self.path('etc/upsnap/upsnap.env')}",
            f"ExecStart={self.path('opt/upsnap/upsnap')} serve --http=${{UPSNAP_HTTP_LISTEN}} --dir={self.path('var/lib/upsnap/pb_data')}",
            "Restart=on-failure",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "MemoryDenyWriteExecute=yes",
            "CapabilityBoundingSet=CAP_NET_RAW",
            "AmbientCapabilities=CAP_NET_RAW",
            "RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK AF_PACKET",
            f"ReadWritePaths={self.path('var/lib/upsnap')}",
        ):
            self.assertIn(expected, unit)
        self.assertNotIn("PrivateUsers=yes", unit)
        self.assertNotIn("PrivateNetwork=yes", unit)

        rows = self.superusers()
        self.assertEqual(len(rows), 1, rows)
        record_id, email, email_vis, pw_hash, token_key, verified = rows[0]
        self.assertEqual(len(record_id), 15)
        self.assertEqual(email, "admin@fixture.example")
        self.assertEqual(email_vis, 0)
        self.assertTrue(pw_hash)
        self.assertEqual(len(token_key), 50)
        self.assertEqual(verified, 1)

        self.assertEqual(self.receipt(), "2.1.0")
        self.assertTrue(self.fixture.lock.exists())

        cmds = self.commands()
        downloads = [arg for cmd in cmds if cmd and cmd[0] == "curl" for arg in cmd[1:] if "/releases/download/" in arg]
        self.assertIn("https://github.com/seriousm4x/UpSnap/releases/download/2.1.0/UpSnap_2.1.0_linux_amd64.zip", downloads)
        probes = [arg for cmd in cmds if cmd and cmd[0] == "curl" for arg in cmd[1:] if "127.0.0.1:8100" in arg]
        self.assertTrue(any(url.endswith("/api/health") for url in probes), probes)
        self.assertTrue(any(cmd and cmd[0] == "runuser" and "migrate" in cmd and "up" in cmd for cmd in cmds), cmds)
        self.assertTrue(any(cmd and cmd[0] == "htpasswd" and "-niBC" in cmd and "10" in cmd for cmd in cmds), cmds)
        self.assertFalse(any(cmd and "superuser" in cmd for cmd in cmds), cmds)

        for sink_name, content in (
            ("commands.jsonl", self.path("commands.jsonl").read_text(encoding="utf-8")),
            ("stdout", result.stdout),
            ("stderr", result.stderr),
            ("logfile", self.path("var/log/aetherflow/install-upsnap.log").read_text(encoding="utf-8")),
            ("upsnap.env", env_file),
        ):
            self.assertNotIn(secret_pass, content, f"Password leaked into {sink_name}")

    def test_short_master_password_falls_back_to_derived_password(self):
        result = self.install(AF_CONFIG_PASS="short9chr")
        self.assertIn("derived password", result.stdout + result.stderr)
        rows = self.superusers()
        self.assertEqual(len(rows), 1)
        self.assertNotIn("short9chr", rows[0][3])

    def test_update_preserves_existing_superuser_operator_env_and_ipv6_bind(self):
        self.install(
            AF_FIXTURE_VERSION="2.1.0",
            AF_BIND_ADDRESS="[::1]",
            AF_UPSNAP_ADMIN_EMAIL="ops@example.com",
        )
        rows_before = self.superusers()
        self.assertEqual(len(rows_before), 1)
        self.assertEqual(rows_before[0][1], "ops@example.com")

        env_path = self.path("etc/upsnap/upsnap.env")
        env_path.write_text(
            env_path.read_text(encoding="utf-8") + "UPSNAP_SCAN_TIMEOUT=1500ms\n",
            encoding="utf-8",
        )

        self.install("update", AF_FIXTURE_VERSION="2.2.0")
        self.assertEqual(self.receipt(), "2.2.0")
        updated = self.env_text()
        self.assertRegex(updated, r"(?m)^UPSNAP_HTTP_LISTEN=\[::1\]:8100$")
        self.assertIn("UPSNAP_SCAN_TIMEOUT=1500ms", updated)
        self.assertEqual(self.superusers(), rows_before)

    def test_sandbox_profile_grants_cap_net_raw_and_af_packet_only_to_upsnap(self):
        source = (ROOT / "packages/system/af-systemd-sandbox").read_text(encoding="utf-8")
        functions = source[source.index("usage() {"):source.index('command_name="${1:-}"')]

        def run_profile(unit):
            proc = subprocess.run(
                ["bash", "-c", "set -euo pipefail\n" + functions + f"\nprofile_block go {unit}\n"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            return proc.stdout.splitlines()

        upsnap_lines = run_profile("af-upsnap.service")
        self.assertIn("CapabilityBoundingSet=CAP_NET_RAW", upsnap_lines)
        self.assertIn("AmbientCapabilities=CAP_NET_RAW", upsnap_lines)
        self.assertIn("RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK AF_PACKET", upsnap_lines)
        self.assertIn("NoNewPrivileges=yes", upsnap_lines)

        other_lines = run_profile("af-glance.service")
        self.assertIn("CapabilityBoundingSet=", other_lines)
        self.assertIn("AmbientCapabilities=", other_lines)
        self.assertIn("RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK", other_lines)

    def test_port_reassignment_preserves_bind_host_and_env(self):
        self.install(AF_BIND_ADDRESS="127.0.0.2", AF_UPSNAP_LOG_LEVEL="WARN")
        self.assertRegex(self.env_text(), r"(?m)^UPSNAP_LOG_LEVEL=WARN$")

        self.install("reinstall", port=18100)
        after = self.env_text()
        self.assertRegex(after, r"(?m)^UPSNAP_HTTP_LISTEN=127\.0\.0\.2:18100$")
        self.assertRegex(after, r"(?m)^UPSNAP_LOG_LEVEL=WARN$")
        probes = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "127.0.0.2:18100" in arg]
        self.assertTrue(any(url == "http://127.0.0.2:18100/api/health" for url in probes), probes)

    def test_target_version_pin_installs_exact_release_and_rejects_malformed(self):
        for rel in ("packages/common.sh", "opt/AetherFlow/packages/common.sh"):
            p = self.path(rel)
            lines = [
                ln for ln in p.read_text(encoding="utf-8").splitlines()
                if "AF_FIXTURE_VERSION" not in ln or not ln.startswith("github_latest_tag() {")
            ]
            p.write_text("\n".join(lines) + "\n", encoding="utf-8")

        self.install(AF_TARGET_VERSION="5.7.4")
        self.assertEqual(self.receipt(), "5.7.4")
        downloads = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "/releases/download/" in arg]
        self.assertIn("https://github.com/seriousm4x/UpSnap/releases/download/5.7.4/UpSnap_5.7.4_linux_amd64.zip", downloads)

        for bad_ver in ("../evil", "latest", "5.7.5;id", "5.7..5", "5.7.5-beta.0"):
            with self.subTest(bad_ver=bad_ver):
                failed = self.fixture.run("update", AF_TARGET_VERSION=bad_ver)
                self.assertNotEqual(failed.returncode, 0)
                self.assertEqual(self.receipt(), "5.7.4")

    def test_validation_symlink_arch_and_checksum_failures_do_not_clobber_or_write_lock(self):
        self.install(AF_FIXTURE_VERSION="2.1.0")
        stable_env = self.env_text()

        for port in (80, 70000):
            with self.subTest(port=port):
                failed = self.fixture.run("install", port=port)
                self.assertNotEqual(failed.returncode, 0)
                self.assertEqual(self.receipt(), "2.1.0")
                self.assertEqual(self.env_text(), stable_env)

        for extra_env in (
            {"AF_BIND_ADDRESS": "127.0.0.1;id"},
            {"AF_UPSNAP_ADMIN_EMAIL": "not-an-email"},
            {"AF_UPSNAP_LOG_LEVEL": "VERBOSE"},
            {"AF_FIXTURE_FAILURE": "corrupt-checksum"},
            {"AF_FIXTURE_FAILURE": "checksum"},
            {"AF_FIXTURE_FAILURE": "archive"},
        ):
            with self.subTest(extra_env=extra_env):
                failed = self.fixture.run("update", AF_FIXTURE_VERSION="2.2.0", **extra_env)
                self.assertNotEqual(failed.returncode, 0, extra_env)
                self.assertEqual(self.receipt(), "2.1.0")
                self.assertEqual(self.env_text(), stable_env)

        with InstallerFixture("upsnap") as fresh:
            env_file = fresh.root / "etc/upsnap/upsnap.env"
            env_file.parent.mkdir(parents=True, exist_ok=True)
            victim = fresh.root / "victim.txt"
            victim.write_text("untouched\n", encoding="utf-8")
            env_file.symlink_to(victim)
            failed = fresh.run("install", AF_CERTBOT_SYNC_BIN=str(fresh.root / "missing-certbot-sync"))
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(fresh.lock.exists())
            self.assertEqual(victim.read_text(encoding="utf-8"), "untouched\n")

        with InstallerFixture("upsnap") as armhf_fx:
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
            self.assertIn("Unsupported architecture for UpSnap: armhf", failed.stderr + failed.stdout)
            self.assertFalse(armhf_fx.lock.exists())

    def test_arm64_hosts_fetch_arm64_release(self):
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
        self.assertIn("https://github.com/seriousm4x/UpSnap/releases/download/2.1.0/UpSnap_2.1.0_linux_arm64.zip", downloads)

    def test_migration_and_readiness_failures_roll_back_binary_db_receipt_and_env(self):
        self.install(AF_FIXTURE_VERSION="2.1.0")
        original_env = self.env_text()
        original_db = self.path("var/lib/upsnap/pb_data/data.db").read_bytes()
        binary = self.path("opt/upsnap/upsnap")
        binary.write_bytes(b"previous-upsnap-release\n")

        for failure_mode, extra in (
            ("migration", {}),
            ("readiness", {"port": 18100, "AF_READINESS_ATTEMPTS": "1"}),
        ):
            with self.subTest(failure_mode=failure_mode):
                failed = self.fixture.run(
                    "update",
                    AF_FIXTURE_VERSION="2.2.0",
                    AF_FIXTURE_FAILURE=failure_mode,
                    **extra,
                )
                self.assertNotEqual(failed.returncode, 0)
                self.assertEqual(self.receipt(), "2.1.0")
                self.assertEqual(binary.read_bytes(), b"previous-upsnap-release\n")
                self.assertEqual(self.env_text(), original_env)
                self.assertEqual(self.path("var/lib/upsnap/pb_data/data.db").read_bytes(), original_db)

    def test_uninstall_keeps_pb_data_and_env_and_purge_removes_only_upsnap(self):
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            getent_stub = directory / "getent"
            getent_stub.write_text(
                getent_stub.read_text().replace(
                    "elif command == 'getent': sys.exit(2)",
                    "elif command == 'getent': sys.exit(0 if 'upsnap' in arguments else 2)",
                    1,
                )
            )
        self.install()
        original_env = self.env_text()
        original_rows = self.superusers()
        unrelated = self.fixture.file("var/lib/unrelated/sentinel", "keep-me\n")

        removed = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse(self.path("opt/upsnap").exists())
        self.assertFalse(self.path("etc/systemd/system/af-upsnap.service").exists())
        self.assertEqual(self.env_text(), original_env)
        self.assertEqual(self.superusers(), original_rows)
        self.assertEqual([cmd for cmd in self.commands() if cmd[:1] == ["userdel"]], [])

        self.install()
        self.assertEqual(self.env_text(), original_env)
        self.assertEqual(self.superusers(), original_rows)

        purged = self.fixture.run("uninstall", DELETE_DATA="true")
        self.assertEqual(purged.returncode, 0, purged.stdout + purged.stderr)
        self.assertFalse(self.fixture.lock.exists())
        for relative in ("opt/upsnap", "etc/upsnap", "var/lib/upsnap"):
            self.assertFalse(self.path(relative).exists(), relative)
        self.assertEqual(list(self.path("opt").glob("upsnap.af-backup.*")), [])
        self.assertTrue([cmd for cmd in self.commands() if cmd[:2] == ["userdel", "upsnap"]])
        self.assertEqual(unrelated.read_text(encoding="utf-8"), "keep-me\n")


if __name__ == "__main__":
    unittest.main()
