"""Trilium Notes installer: release filtering, layout, INI retention, loopback bootstrap, rollback, and retention."""
import configparser
import http.server
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import threading
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


ROOT = Path(__file__).resolve().parents[1]
INSTALLER_PATH = ROOT / "packages/package/install/installpackage-trilium"


def _extract_bootstrap_script() -> str:
    source = INSTALLER_PATH.read_text(encoding="utf-8")
    return next(
        block
        for block in re.findall(r"<<'PYEOF'\n(.*?)\nPYEOF", source, re.DOTALL)
        if "/api/setup/status" in block
    )


class _TriliumMockServer:
    def __init__(self, *, initialized=False, password_set=False, has_existing_data=False):
        self.initialized = initialized
        self.password_set = password_set
        self.has_existing_data = has_existing_data
        self.requests = []
        self.received_password = None
        state = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                state.requests.append(("GET", self.path, None))
                if self.path == "/api/setup/status":
                    payload = json.dumps({
                        "isInitialized": state.initialized,
                        "schemaExists": state.initialized,
                        "authRequired": False,
                        "hasExistingData": state.has_existing_data,
                    }).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                elif self.path == "/set-password":
                    self.send_response(302)
                    self.send_header("Location", "login" if state.password_set else ".")
                    self.end_headers()
                else:
                    self.send_response(404)
                    self.end_headers()

            def do_POST(self):
                length = int(self.headers.get("Content-Length") or "0")
                raw = self.rfile.read(length) if length else b""
                body = json.loads(raw.decode("utf-8")) if raw else {}
                state.requests.append(("POST", self.path, body))
                if self.path == "/api/setup/new-document":
                    state.initialized = True
                    self.send_response(204)
                    self.end_headers()
                elif self.path == "/set-password":
                    if state.password_set:
                        self.send_response(400)
                        self.end_headers()
                        return
                    p1 = (body.get("password1") or "").strip()
                    p2 = (body.get("password2") or "").strip()
                    if p1 != p2 or len(p1) < 4:
                        self.send_response(400)
                        self.end_headers()
                        return
                    state.password_set = True
                    state.received_password = p1
                    self.send_response(302)
                    self.send_header("Location", "login")
                    self.end_headers()
                else:
                    self.send_response(404)
                    self.end_headers()

            def log_message(self, format, *args):
                pass

        self.server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()


class TriliumInstallerTests(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def setUp(self):
        self.fixture = InstallerFixture("trilium")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        run = self.fixture.run
        missing_helper = str(self.root / "missing-certbot-sync")
        self.fixture.run = lambda action="install", port=None, **environment: run(
            action, port, **{"AF_CERTBOT_SYNC_BIN": missing_helper, **environment}
        )

    def path(self, relative):
        return self.root / relative

    def ini(self):
        parser = configparser.ConfigParser(interpolation=None)
        parser.optionxform = str
        parser.read_string(self.path("etc/trilium/config.ini").read_text(encoding="utf-8"))
        return parser

    def env(self):
        parsed = {}
        for line in self.path("etc/trilium/trilium.env").read_text(encoding="utf-8").splitlines():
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
        return self.path("opt/trilium/.af-version").read_text(encoding="utf-8").strip()

    def commands(self):
        return [json.loads(line) for line in self.path("commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("trilium")

    def test_fresh_install_layout_hardening_web_clipper_filter_and_readiness(self):
        result = self.install(AF_FIXTURE_VERSION="0.108.1")
        cfg = self.ini()
        self.assertEqual(cfg["General"]["noAuthentication"], "false")
        self.assertEqual(cfg["General"]["noBackup"], "false")
        self.assertEqual(cfg["Network"]["host"], "127.0.0.1")
        self.assertEqual(cfg["Network"]["port"], "8093")
        self.assertEqual(cfg["Network"]["https"], "false")
        self.assertEqual(cfg["Network"]["trustedReverseProxy"], "loopback")

        env = self.env()
        self.assertEqual(env["TRILIUM_DATA_DIR"], str(self.path("var/lib/trilium")))
        self.assertEqual(env["TRILIUM_CONFIG_INI_PATH"], str(self.path("etc/trilium/config.ini")))
        self.assertNotIn("TRILIUM_PORT", env)
        self.assertNotIn("TRILIUM_HOST", env)

        for relative, mode in (
            ("etc/trilium", 0o750),
            ("var/lib/trilium", 0o750),
            ("etc/trilium/config.ini", 0o640),
            ("etc/trilium/trilium.env", 0o640),
            ("opt/trilium", 0o755),
            ("opt/trilium/node/bin/node", 0o755),
            ("opt/trilium/trilium.sh", 0o755),
            ("opt/trilium/main.mjs", 0o644),
            ("opt/trilium/.af-version", 0o644),
            ("etc/systemd/system/af-trilium.service", 0o644),
        ):
            self.assertEqual(self.path(relative).stat().st_mode & 0o777, mode, relative)

        unit = self.path("etc/systemd/system/af-trilium.service").read_text(encoding="utf-8")
        for expected in (
            "User=trilium",
            "Group=trilium",
            f"WorkingDirectory={self.path('opt/trilium')}",
            f"EnvironmentFile={self.path('etc/trilium/trilium.env')}",
            f"ExecStart={self.path('opt/trilium/node/bin/node')} {self.path('opt/trilium/main.mjs')}",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "CapabilityBoundingSet=",
            f"ReadWritePaths={self.path('var/lib/trilium')}",
        ):
            self.assertIn(expected, unit)
        self.assertNotIn("MemoryDenyWriteExecute=yes", unit)

        self.assertEqual(self.receipt(), "0.108.1")
        self.assertTrue(self.fixture.lock.exists())

        downloads = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "/releases/download/" in arg]
        self.assertIn(
            "https://github.com/TriliumNext/Trilium/releases/download/v0.108.1/TriliumNotes-Server-v0.108.1-linux-x64.tar.xz",
            downloads,
        )
        probes = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "127.0.0.1:8093" in arg]
        self.assertTrue(any(url.endswith("/api/health-check") for url in probes), probes)
        self.assertNotIn("bootstrap-password", result.stdout + result.stderr)

    def test_target_version_pin_and_arm64_selection(self):
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            dpkg_stub = directory / "dpkg"
            dpkg_stub.write_text(
                dpkg_stub.read_text().replace(
                    "print('amd64' if '--print-architecture' in arguments else '')",
                    "print('arm64' if '--print-architecture' in arguments else '')",
                    1,
                )
            )
        self.install(AF_TARGET_VERSION="0.108.0")
        self.assertEqual(self.receipt(), "0.108.0")
        downloads = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "/releases/download/" in arg]
        self.assertIn(
            "https://github.com/TriliumNext/Trilium/releases/download/v0.108.0/TriliumNotes-Server-v0.108.0-linux-arm64.tar.xz",
            downloads,
        )

    def test_update_preserves_ini_edits_and_reassignment_updates_port(self):
        self.install(AF_FIXTURE_VERSION="0.108.0")
        ini_path = self.path("etc/trilium/config.ini")
        text = ini_path.read_text(encoding="utf-8")
        text = text.replace("noBackup=false", "noBackup=true")
        text += "\n# operator note\n[Session]\ncookieMaxAge=86400\n"
        ini_path.write_text(text, encoding="utf-8")

        self.install("update", port=18093, AF_FIXTURE_VERSION="0.108.1", AF_BIND_ADDRESS="[::1]")
        self.assertEqual(self.receipt(), "0.108.1")
        cfg = self.ini()
        self.assertEqual(cfg["Network"]["host"], "::1")
        self.assertEqual(cfg["Network"]["port"], "18093")
        self.assertEqual(cfg["General"]["noBackup"], "true")
        self.assertEqual(cfg["Session"]["cookieMaxAge"], "86400")
        self.assertIn("# operator note", ini_path.read_text(encoding="utf-8"))

        # Subsequent reinstall preserves custom bind host when AF_BIND_ADDRESS is omitted.
        self.install("reinstall", port=18094, AF_FIXTURE_VERSION="0.108.1")
        cfg2 = self.ini()
        self.assertEqual(cfg2["Network"]["host"], "::1")
        self.assertEqual(cfg2["Network"]["port"], "18094")
        probes = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "[::1]:18094" in arg]
        self.assertTrue(any(url == "http://[::1]:18094/api/health-check" for url in probes), probes)

    def test_validation_symlink_arch_and_checksum_failures_fail_closed(self):
        self.install(AF_FIXTURE_VERSION="0.108.0")
        original_ini = self.path("etc/trilium/config.ini").read_text(encoding="utf-8")

        for extra_env in (
            {"AF_APP_PORT": "80"},
            {"AF_APP_PORT": "70000"},
            {"AF_BIND_ADDRESS": "127.0.0.1;id"},
            {"AF_TARGET_VERSION": "web-clipper-v1.1.1"},
            {"AF_TARGET_VERSION": "0.108.0-rc.1"},
            {"AF_TARGET_VERSION": "../evil"},
            {"AF_TARGET_VERSION": "99.99.99"},
            {"AF_UPDATE_CHANNEL": "nightly"},
            {"AF_FIXTURE_FAILURE": "corrupt-checksum"},
            {"AF_FIXTURE_FAILURE": "checksum"},
            {"AF_FIXTURE_FAILURE": "archive"},
            {"AF_FIXTURE_FAILURE": "trilium-layout"},
        ):
            with self.subTest(extra_env=extra_env):
                port_override = int(extra_env["AF_APP_PORT"]) if "AF_APP_PORT" in extra_env else None
                env_copy = {k: v for k, v in extra_env.items() if k != "AF_APP_PORT"}
                failed = self.fixture.run("update", port=port_override, AF_FIXTURE_VERSION="0.108.1", **env_copy)
                self.assertNotEqual(failed.returncode, 0, extra_env)
                self.assertEqual(self.receipt(), "0.108.0")
                self.assertEqual(self.path("etc/trilium/config.ini").read_text(encoding="utf-8"), original_ini)
                self.assertTrue(self.path("opt/trilium/main.mjs").is_file())

        with InstallerFixture("trilium") as fresh:
            cfg_file = fresh.root / "etc/trilium/config.ini"
            cfg_file.parent.mkdir(parents=True, exist_ok=True)
            victim = fresh.root / "victim.txt"
            victim.write_text("untouched\n", encoding="utf-8")
            cfg_file.symlink_to(victim)
            failed = fresh.run("install", AF_CERTBOT_SYNC_BIN=str(fresh.root / "missing-certbot-sync"))
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(fresh.lock.exists())
            self.assertEqual(victim.read_text(encoding="utf-8"), "untouched\n")

        with InstallerFixture("trilium") as armhf_fx:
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
            self.assertIn("Unsupported architecture for Trilium Notes: armhf", failed.stderr + failed.stdout)
            self.assertFalse(armhf_fx.lock.exists())

    def test_readiness_failure_on_update_rolls_back_runtime_config_and_database(self):
        self.install(AF_FIXTURE_VERSION="0.108.0")
        db_file = self.path("var/lib/trilium/document.db")
        db_file.write_text("schema-v1\n", encoding="utf-8")
        original_ini = self.path("etc/trilium/config.ini").read_text(encoding="utf-8")
        node_bin = self.path("opt/trilium/node/bin/node")
        node_bin.write_bytes(b"previous-trilium-node\n")

        failed = self.fixture.run(
            "update",
            port=18095,
            AF_FIXTURE_VERSION="0.108.1",
            AF_FIXTURE_FAILURE="readiness",
            AF_FIXTURE_MIGRATION_STATE="var/lib/trilium/document.db",
            AF_FIXTURE_MIGRATION_RUNTIME="opt/trilium/node/bin/node",
            AF_READINESS_ATTEMPTS="1",
        )
        self.assertNotEqual(failed.returncode, 0)
        self.assertTrue(self.path("migration-writes.jsonl").is_file())
        self.assertEqual(self.receipt(), "0.108.0")
        self.assertEqual(node_bin.read_bytes(), b"previous-trilium-node\n")
        self.assertEqual(self.path("etc/trilium/config.ini").read_text(encoding="utf-8"), original_ini)
        self.assertEqual(db_file.read_text(encoding="utf-8"), "schema-v1\n")

    def test_loopback_password_bootstrap_initializes_fresh_and_skips_existing(self):
        program = _extract_bootstrap_script()

        fresh_srv = _TriliumMockServer(initialized=False, password_set=False)
        self.addCleanup(fresh_srv.close)
        env = {
            **os.environ,
            "AF_TRILIUM_BOOTSTRAP_HOST": "127.0.0.1",
            "AF_TRILIUM_BOOTSTRAP_PORT": str(fresh_srv.port),
            "AF_TRILIUM_SEED_PASS": "super-secret-master-pass",
        }
        res = subprocess.run([sys.executable, "-I", "-"], input=program, env=env, capture_output=True, text=True, timeout=15)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue(fresh_srv.initialized)
        self.assertTrue(fresh_srv.password_set)
        self.assertEqual(fresh_srv.received_password, "super-secret-master-pass")
        self.assertNotIn("super-secret-master-pass", res.stdout + res.stderr)
        self.assertEqual(
            [(m, p) for m, p, _ in fresh_srv.requests],
            [
                ("GET", "/api/setup/status"),
                ("POST", "/api/setup/new-document"),
                ("GET", "/api/setup/status"),
                ("GET", "/set-password"),
                ("POST", "/set-password"),
                ("GET", "/set-password"),
            ],
        )

        # Second run against the already-initialized server must NOT call new-document or POST /set-password.
        fresh_srv.requests.clear()
        res2 = subprocess.run([sys.executable, "-I", "-"], input=program, env=env, capture_output=True, text=True, timeout=15)
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(
            [(m, p) for m, p, _ in fresh_srv.requests],
            [("GET", "/api/setup/status"), ("GET", "/set-password")],
        )

        # Refuses non-loopback host before making any network call.
        bad_env = {**env, "AF_TRILIUM_BOOTSTRAP_HOST": "192.0.2.10"}
        bad_res = subprocess.run([sys.executable, "-I", "-"], input=program, env=bad_env, capture_output=True, text=True, timeout=15)
        self.assertNotEqual(bad_res.returncode, 0)
        self.assertIn("non-loopback", bad_res.stderr)

        # Refuses to overwrite existing data reported by setup status.
        existing_srv = _TriliumMockServer(initialized=False, password_set=False, has_existing_data=True)
        self.addCleanup(existing_srv.close)
        ex_env = {**env, "AF_TRILIUM_BOOTSTRAP_PORT": str(existing_srv.port)}
        ex_res = subprocess.run([sys.executable, "-I", "-"], input=program, env=ex_env, capture_output=True, text=True, timeout=15)
        self.assertNotEqual(ex_res.returncode, 0)
        self.assertFalse(any(p == "/api/setup/new-document" for _, p, _ in existing_srv.requests))

    def test_uninstall_retains_data_and_purge_removes_only_trilium(self):
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            getent_stub = directory / "getent"
            getent_stub.write_text(
                getent_stub.read_text().replace(
                    "elif command == 'getent': sys.exit(2)",
                    "elif command == 'getent': sys.exit(0 if 'trilium' in arguments else 2)",
                    1,
                )
            )
        unrelated = self.fixture.file("var/lib/other-app/state.db", "keep-me\n")
        self.install(AF_FIXTURE_VERSION="0.108.1")
        self.fixture.file("var/lib/trilium/document.db", "notes-db\n")
        self.fixture.file("var/lib/trilium/session_secret.txt", "secret-token\n")

        removed = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse(self.path("opt/trilium").exists())
        self.assertFalse(self.path("etc/systemd/system/af-trilium.service").exists())
        self.assertEqual(self.path("var/lib/trilium/document.db").read_text(encoding="utf-8"), "notes-db\n")
        self.assertTrue(self.path("etc/trilium/config.ini").is_file())
        self.assertEqual([cmd for cmd in self.commands() if cmd[:1] == ["userdel"]], [])

        # Idempotent remove when already removed exits 0.
        removed_again = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(removed_again.returncode, 0, removed_again.stdout + removed_again.stderr)

        # Reinstall reuses retained data.
        self.install(AF_FIXTURE_VERSION="0.108.1")
        self.assertEqual(self.path("var/lib/trilium/document.db").read_text(encoding="utf-8"), "notes-db\n")

        # Explicit purge deletes only trilium files and account.
        purged = self.fixture.run("uninstall", DELETE_DATA="true")
        self.assertEqual(purged.returncode, 0, purged.stdout + purged.stderr)
        self.assertFalse(self.fixture.lock.exists())
        for relative in ("opt/trilium", "etc/trilium", "var/lib/trilium"):
            self.assertFalse(self.path(relative).exists(), relative)
        self.assertEqual(list(self.path("opt").glob("trilium.af-backup.*")), [])
        self.assertTrue([cmd for cmd in self.commands() if cmd[:2] == ["userdel", "trilium"]])
        self.assertEqual(unrelated.read_text(encoding="utf-8"), "keep-me\n")


if __name__ == "__main__":
    unittest.main()
