"""Mylar3 installer: Git tag staging, hash-pinned venv, config/encryption preservation, rollback, and retention."""
import configparser
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import stage_common_sh_into  # noqa: E402
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


class Mylar3InstallerTests(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def setUp(self):
        self.fixture = InstallerFixture("mylar3")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        run = self.fixture.run
        missing_helper = str(self.root / "missing-certbot-sync")
        self.fixture.run = lambda action="install", port=None, **environment: run(
            action, port, **{"AF_CERTBOT_SYNC_BIN": missing_helper, **environment}
        )

    def path(self, relative):
        return self.root / relative

    def install(self, action="install", port=None, **environment):
        result = self.fixture.run(action, port=port, **environment)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def receipt(self):
        return self.path("opt/mylar3/.af-version").read_text().strip()

    def commands(self):
        return [json.loads(line) for line in self.path("commands.jsonl").read_text().splitlines() if line.strip()]

    def parse_config(self):
        cfg = configparser.ConfigParser(interpolation=None)
        cfg.read(self.path("etc/mylar3/config.ini"), encoding="utf-8")
        return cfg

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("mylar3")

    def test_fresh_install_layout_config_hardening_and_readiness(self):
        secret_pass = "mylar3-super-secret-pass-4321"
        result = self.install(AF_FIXTURE_VERSION="0.11.0", AF_CONFIG_PASS=secret_pass)

        cfg = self.parse_config()
        self.assertEqual(cfg.get("General", "auto_update"), "False")
        self.assertEqual(cfg.get("General", "launch_browser"), "False")
        self.assertEqual(cfg.get("Interface", "http_host"), "127.0.0.1")
        self.assertEqual(cfg.get("Interface", "http_port"), "8092")
        self.assertEqual(cfg.get("Interface", "http_root"), "/")
        self.assertEqual(cfg.get("Interface", "authentication"), "2")
        self.assertEqual(cfg.get("Interface", "http_username"), "admin")
        self.assertEqual(cfg.get("Interface", "http_password"), secret_pass)
        self.assertEqual(cfg.get("API", "api_enabled"), "True")
        api_key = cfg.get("API", "api_key")
        self.assertEqual(len(api_key), 32)
        self.assertTrue(all(ch in "0123456789abcdef" for ch in api_key), api_key)
        self.assertEqual(cfg.get("Git", "git_user"), "MylarComics")
        self.assertEqual(cfg.get("Git", "git_branch"), "stable")
        self.assertEqual(cfg.get("Git", "check_github"), "False")
        self.assertEqual(cfg.get("Git", "check_github_on_startup"), "False")
        self.assertEqual(cfg.get("Metatagging", "ct_settingspath"), str(self.path("var/lib/mylar3/.ComicTagger")))

        # .git is stripped while .LAST_RELEASE, requirements.txt, ascii_logo.nfo, and .venv/bin/pip remain.
        self.assertFalse(self.path("opt/mylar3/.git").exists())
        for kept in ("opt/mylar3/.LAST_RELEASE", "opt/mylar3/requirements.txt", "opt/mylar3/ascii_logo.nfo", "opt/mylar3/.venv/bin/pip"):
            self.assertTrue(self.path(kept).is_file(), kept)

        for relative, mode in (
            ("etc/mylar3", 0o750),
            ("etc/mylar3/config.ini", 0o600),
            ("var/lib/mylar3", 0o750),
            ("opt/mylar3", 0o755),
            ("opt/mylar3/Mylar.py", 0o755),
            ("opt/mylar3/.af-version", 0o644),
            ("etc/systemd/system/af-mylar3.service", 0o644),
        ):
            self.assertEqual(self.path(relative).stat().st_mode & 0o777, mode, relative)

        unit = self.path("etc/systemd/system/af-mylar3.service").read_text()
        for expected in (
            "Type=simple",
            "User=mylar3",
            "Group=mylar3",
            f"WorkingDirectory={self.path('opt/mylar3')}",
            f"Environment=HOME={self.path('var/lib/mylar3')}",
            f"ExecStart={self.path('opt/mylar3/.venv/bin/python')} {self.path('opt/mylar3/Mylar.py')} --nolaunch --datadir {self.path('var/lib/mylar3')} --config {self.path('etc/mylar3/config.ini')} --port 8092",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "CapabilityBoundingSet=",
            f"ReadWritePaths={self.path('var/lib/mylar3')} {self.path('etc/mylar3')}",
        ):
            self.assertIn(expected, unit)
        self.assertNotIn("MemoryDenyWriteExecute=yes", unit)

        self.assertEqual(self.receipt(), "0.11.0")
        self.assertTrue(self.fixture.lock.exists())

        cmds = self.commands()
        self.assertTrue(
            any(cmd[0] == "pip" and "--report" in cmd and "setuptools" in cmd for cmd in cmds),
            cmds,
        )
        self.assertTrue(
            any(cmd[0] == "pip" and "--require-hashes" in cmd and "--no-deps" in cmd for cmd in cmds),
            cmds,
        )
        hashed_reqs = self.path("mylar3-hashed-reqs.txt").read_text()
        self.assertTrue(
            any(line.startswith("setuptools==") and "--hash=sha256:" in line for line in hashed_reqs.splitlines()),
            hashed_reqs,
        )
        import_check_indices = [
            idx for idx, cmd in enumerate(cmds)
            if cmd[:2] == ["python", "-c"] and len(cmd) >= 3 and "import natsort" in cmd[2]
        ]
        restart_indices = [
            idx for idx, cmd in enumerate(cmds)
            if cmd[:3] == ["systemctl", "restart", "af-mylar3"]
        ]
        self.assertTrue(import_check_indices, cmds)
        self.assertTrue(restart_indices, cmds)
        self.assertLess(import_check_indices[-1], restart_indices[0], cmds)
        installer_src = (matrix.ROOT / "packages/package/install/installpackage-mylar3").read_text()
        self.assertIn('write_lock "$PACKAGE_NAME" 9>&-', installer_src)
        probes = [arg for cmd in cmds if cmd and cmd[0] == "curl" for arg in cmd[1:] if "127.0.0.1:8092" in arg]
        self.assertTrue(any(url.endswith("/auth/login") for url in probes), probes)

        logfile = self.path("var/log/aetherflow/install-mylar3.log").read_text()
        for sink_name, content in (
            ("commands.jsonl", self.path("commands.jsonl").read_text()),
            ("stdout", result.stdout),
            ("stderr", result.stderr),
            ("logfile", logfile),
        ):
            self.assertNotIn(secret_pass, content, f"Password leaked into {sink_name}")
            self.assertNotIn(api_key, content, f"API key leaked into {sink_name}")

    def test_update_preserves_encrypted_secrets_custom_ipv6_bind_and_operator_sections(self):
        self.install(AF_FIXTURE_VERSION="0.10.0", AF_BIND_ADDRESS="[::1]")
        cfg_file = self.path("etc/mylar3/config.ini")
        # Simulate Mylar3's first-run encryption of http_password and api_key (values > 32 chars)
        # plus operator customizations and extra INI sections.
        encrypted_pass = "gAAAAABencrypted_mylar_password_token_longer_than_32_chars=="
        encrypted_api = "gAAAAABencrypted_mylar_api_key_token_longer_than_32_chars=="
        cfg_text = cfg_file.read_text()
        cfg = self.parse_config()
        cfg_text = cfg_text.replace(cfg.get("Interface", "http_password"), encrypted_pass)
        cfg_text = cfg_text.replace(cfg.get("API", "api_key"), encrypted_api)
        cfg_text += "\n[SABnzbd]\nsab_host = http://127.0.0.1:8080\n"
        cfg_file.write_text(cfg_text)

        self.install("update", AF_FIXTURE_VERSION="0.11.0")
        self.assertEqual(self.receipt(), "0.11.0")
        updated = self.parse_config()
        self.assertEqual(updated.get("Interface", "http_host"), "::1")
        self.assertEqual(updated.get("Interface", "http_port"), "8092")
        self.assertEqual(updated.get("Interface", "http_password"), encrypted_pass)
        self.assertEqual(updated.get("API", "api_key"), encrypted_api)
        self.assertEqual(updated.get("SABnzbd", "sab_host"), "http://127.0.0.1:8080")
        self.assertEqual(updated.get("General", "auto_update"), "False")
        self.assertEqual(updated.get("Git", "check_github"), "False")

    def test_port_reassignment_updates_config_and_unit_preserving_bind_and_secrets(self):
        self.install(AF_FIXTURE_VERSION="0.11.0", AF_BIND_ADDRESS="127.0.0.2")
        original_api = self.parse_config().get("API", "api_key")
        original_pass = self.parse_config().get("Interface", "http_password")

        self.install("reinstall", port=18092, AF_FIXTURE_VERSION="0.11.0")
        updated = self.parse_config()
        self.assertEqual(updated.get("Interface", "http_host"), "127.0.0.2")
        self.assertEqual(updated.get("Interface", "http_port"), "18092")
        self.assertEqual(updated.get("API", "api_key"), original_api)
        self.assertEqual(updated.get("Interface", "http_password"), original_pass)
        self.assertIn("--port 18092", self.path("etc/systemd/system/af-mylar3.service").read_text())
        probes = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "127.0.0.2:18092" in arg]
        self.assertTrue(any(url == "http://127.0.0.2:18092/auth/login" for url in probes), probes)

    def test_target_version_pin_and_malformed_rejection(self):
        self.install(AF_FIXTURE_VERSION="0.10.0", AF_TARGET_VERSION="0.10.0")
        self.assertEqual(self.receipt(), "0.10.0")

        for bad_ver in ("latest", "../0.10.0", "v0.10.0;id", "main", "0.10.0-beta.1"):
            with self.subTest(bad_ver=bad_ver):
                failed = self.fixture.run("update", AF_TARGET_VERSION=bad_ver)
                self.assertNotEqual(failed.returncode, 0)
                self.assertEqual(self.receipt(), "0.10.0")

    def test_validation_symlink_clone_pip_and_arch_failures_do_not_clobber(self):
        self.install(AF_FIXTURE_VERSION="0.10.0")
        original_cfg = self.path("etc/mylar3/config.ini").read_text()

        for port in (80, 70000):
            with self.subTest(port=port):
                failed = self.fixture.run("install", port=port)
                self.assertNotEqual(failed.returncode, 0)
                self.assertEqual(self.receipt(), "0.10.0")

        for extra_env in (
            {"AF_BIND_ADDRESS": "127.0.0.1;id"},
            {"AF_CONFIG_USER": "bad:user"},
            {"AF_FIXTURE_FAILURE": "clone"},
            {"AF_FIXTURE_FAILURE": "pip-build"},
        ):
            with self.subTest(extra_env=extra_env):
                failed = self.fixture.run("update", AF_FIXTURE_VERSION="0.11.0", **extra_env)
                self.assertNotEqual(failed.returncode, 0, extra_env)
                self.assertEqual(self.receipt(), "0.10.0")
                self.assertEqual(self.path("etc/mylar3/config.ini").read_text(), original_cfg)

        with InstallerFixture("mylar3") as fresh:
            target = fresh.root / "etc/mylar3/config.ini"
            target.parent.mkdir(parents=True, exist_ok=True)
            victim = fresh.root / "victim.txt"
            victim.write_text("untouched\n")
            target.symlink_to(victim)
            failed = fresh.run("install", AF_CERTBOT_SYNC_BIN=str(fresh.root / "missing-certbot-sync"))
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(fresh.lock.exists())
            self.assertEqual(victim.read_text(), "untouched\n")

        with InstallerFixture("mylar3") as armhf_fx:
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
            self.assertIn("Unsupported architecture for Mylar3: armhf", failed.stderr + failed.stdout)
            self.assertFalse(armhf_fx.lock.exists())

    def test_write_lock_closes_fd9_so_detached_certbot_sync_cannot_hold_installer_lock(self):
        installer_src = (matrix.ROOT / "packages/package/install/installpackage-mylar3").read_text()
        self.assertIn('write_lock "$PACKAGE_NAME" 9>&-', installer_src)
        self.assertIsNotNone(shutil.which("flock"), "host flock required for FD-inheritance check")
        with tempfile.TemporaryDirectory(prefix="af-mylar3-fd9-", dir="/var/tmp") as tmpdir:
            tmp = Path(tmpdir)
            tmp.chmod(0o755)
            (tmp / "install").mkdir(mode=0o755)
            (tmp / "install").chmod(0o755)
            (tmp / "run").mkdir(mode=0o755)
            (tmp / "run").chmod(0o755)
            common_sh = stage_common_sh_into(tmp / "packages", rebase_root=tmp)
            helper = tmp / "slow-certbot-sync"
            helper.write_text("#!/bin/bash\nsleep 2\n", encoding="utf-8")
            helper.chmod(0o755)
            lock_file = tmp / "run/aetherflow/locks/aetherflow-mylar3.lock"
            env = {
                **os.environ,
                "LOCK_DIR": str(tmp / "install"),
                "AF_CERTBOT_SYNC_BIN": str(helper),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
            }
            first = subprocess.run(
                [
                    "bash",
                    "-ceu",
                    f'source "{common_sh}"; af_open_package_lock mylar3 9; flock -n 9; write_lock mylar3 9>&-',
                ],
                env=env,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
            # Immediately attempt a non-blocking flock while slow-certbot-sync is still running.
            second = subprocess.run(
                ["flock", "-n", str(lock_file), "true"],
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(second.returncode, 0, "Detached helper inherited lock FD 9")

    def test_import_check_failure_fails_fast_before_restart_and_rolls_back(self):
        self.install(AF_FIXTURE_VERSION="0.10.0")
        db_file = self.fixture.file("var/lib/mylar3/mylar.db", "sqlite-v010\n")
        original_cfg = self.path("etc/mylar3/config.ini").read_text()
        script = self.path("opt/mylar3/Mylar.py")
        script.write_bytes(b"#!/usr/bin/env python3\n# v0.10.0\n")
        script.chmod(0o755)
        before_count = len(self.commands())

        failed = self.fixture.run(
            "update",
            AF_FIXTURE_VERSION="0.11.0",
            AF_FIXTURE_FAILURE="import-check",
        )
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("natsort", failed.stderr + failed.stdout)
        self.assertEqual(self.receipt(), "0.10.0")
        self.assertEqual(script.read_bytes(), b"#!/usr/bin/env python3\n# v0.10.0\n")
        self.assertEqual(self.path("etc/mylar3/config.ini").read_text(), original_cfg)
        self.assertEqual(db_file.read_text(), "sqlite-v010\n")
        update_cmds = self.commands()[before_count:]
        # Never enabled or polled the broken 0.11.0 build; rollback restarted the restored 0.10.0 service.
        self.assertFalse(
            any(cmd[:3] == ["systemctl", "enable", "af-mylar3"] for cmd in update_cmds),
            update_cmds,
        )
        self.assertFalse(
            any(cmd[0] == "curl" and any("/auth/login" in arg for arg in cmd[1:]) for cmd in update_cmds),
            update_cmds,
        )

        with InstallerFixture("mylar3") as fresh:
            fresh_failed = fresh.run(
                "install",
                AF_FIXTURE_VERSION="0.11.0",
                AF_FIXTURE_FAILURE="import-check",
                AF_CERTBOT_SYNC_BIN=str(fresh.root / "missing-certbot-sync"),
            )
            self.assertNotEqual(fresh_failed.returncode, 0)
            self.assertIn("natsort", fresh_failed.stderr + fresh_failed.stdout)
            fresh_cmds = [json.loads(line) for line in (fresh.root / "commands.jsonl").read_text().splitlines() if line.strip()]
            self.assertFalse(
                any(cmd[:3] == ["systemctl", "restart", "af-mylar3"] for cmd in fresh_cmds),
                fresh_cmds,
            )

    def test_readiness_failure_on_update_rolls_back_runtime_db_config_and_receipt(self):
        self.install(AF_FIXTURE_VERSION="0.10.0")
        db_file = self.fixture.file("var/lib/mylar3/mylar.db", "sqlite-v010\n")
        original_cfg = self.path("etc/mylar3/config.ini").read_text()
        script = self.path("opt/mylar3/Mylar.py")
        script.write_bytes(b"#!/usr/bin/env python3\n# v0.10.0\n")
        script.chmod(0o755)

        failed = self.fixture.run(
            "update",
            AF_FIXTURE_VERSION="0.11.0",
            AF_FIXTURE_FAILURE="readiness",
            AF_READINESS_ATTEMPTS="1",
            AF_BIND_ADDRESS="127.0.0.9",
        )
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("did not become ready", failed.stderr + failed.stdout)
        self.assertEqual(self.receipt(), "0.10.0")
        self.assertEqual(script.read_bytes(), b"#!/usr/bin/env python3\n# v0.10.0\n")
        self.assertEqual(self.path("etc/mylar3/config.ini").read_text(), original_cfg)
        self.assertEqual(db_file.read_text(), "sqlite-v010\n")

    def test_uninstall_keeps_data_and_purge_removes_only_mylar3(self):
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            getent_stub = directory / "getent"
            getent_stub.write_text(
                getent_stub.read_text().replace(
                    "elif command == 'getent': sys.exit(2)",
                    "elif command == 'getent': sys.exit(0 if 'mylar3' in arguments else 2)",
                    1,
                )
            )
        unrelated = self.fixture.file("var/lib/unrelated/state.db", "keep-me\n")
        self.install(AF_FIXTURE_VERSION="0.11.0")
        db_file = self.fixture.file("var/lib/mylar3/mylar.db", "comics-db\n")
        original_cfg = self.path("etc/mylar3/config.ini").read_text()

        removed = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse(self.path("opt/mylar3").exists())
        self.assertFalse(self.path("etc/systemd/system/af-mylar3.service").exists())
        self.assertEqual(db_file.read_text(), "comics-db\n")
        self.assertEqual(self.path("etc/mylar3/config.ini").read_text(), original_cfg)
        self.assertEqual([cmd for cmd in self.commands() if cmd[:1] == ["userdel"]], [])

        self.install(AF_FIXTURE_VERSION="0.11.0")
        self.assertEqual(db_file.read_text(), "comics-db\n")
        self.assertEqual(self.path("etc/mylar3/config.ini").read_text(), original_cfg)

        purged = self.fixture.run("uninstall", DELETE_DATA="true")
        self.assertEqual(purged.returncode, 0, purged.stdout + purged.stderr)
        self.assertFalse(self.fixture.lock.exists())
        for relative in ("opt/mylar3", "etc/mylar3", "var/lib/mylar3"):
            self.assertFalse(self.path(relative).exists(), relative)
        self.assertEqual(list(self.path("opt").glob("mylar3.af-backup.*")), [])
        self.assertTrue([cmd for cmd in self.commands() if cmd[:2] == ["userdel", "mylar3"]])
        self.assertEqual(unrelated.read_text(), "keep-me\n")


if __name__ == "__main__":
    unittest.main()
