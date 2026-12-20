"""Stash installer: provenance, config seeding/merging, GraphQL migration, rollback, and retention."""
import http.server
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.parse
import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


class StashInstallerTests(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def setUp(self):
        self.fixture = InstallerFixture("stash")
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
        for line in self.path("etc/stash/stash.env").read_text().splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith("#") or "=" not in stripped:
                continue
            key, val = stripped.split("=", 1)
            parsed[key] = val
        return parsed

    def config(self):
        return yaml.safe_load(self.path("var/lib/stash/config.yml").read_text())

    def install(self, action="install", port=None, **environment):
        result = self.fixture.run(action, port=port, **environment)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def receipt(self):
        return self.path("opt/stash/.af-version").read_text().strip()

    def commands(self):
        return [json.loads(line) for line in self.path("commands.jsonl").read_text().splitlines() if line.strip()]

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle("stash")

    def test_fresh_install_layout_seeding_hardening_and_readiness(self):
        result = self.install(AF_FIXTURE_VERSION="0.32.1")
        env = self.env()
        self.assertEqual(env["STASH_CONFIG_FILE"], str(self.path("var/lib/stash/config.yml")))
        self.assertEqual(env["STASH_HOST"], "127.0.0.1")
        self.assertEqual(env["STASH_PORT"], "9999")

        cfg = self.config()
        self.assertEqual(cfg["host"], "127.0.0.1")
        self.assertEqual(cfg["port"], 9999)
        self.assertIs(cfg["nobrowser"], True)
        self.assertEqual(cfg["database"], str(self.path("var/lib/stash/stash-go.sqlite")))
        self.assertEqual(cfg["generated"], str(self.path("var/lib/stash/generated")))
        self.assertEqual(cfg["cache"], str(self.path("var/lib/stash/cache")))
        self.assertEqual(cfg["blobs_storage"], "FILESYSTEM")
        self.assertEqual(cfg["blobs_path"], str(self.path("var/lib/stash/blobs")))
        self.assertEqual(cfg["metadata"], str(self.path("var/lib/stash/metadata")))
        self.assertEqual(cfg["plugins_path"], str(self.path("var/lib/stash/plugins")))
        self.assertEqual(cfg["scrapers_path"], str(self.path("var/lib/stash/scrapers")))
        self.assertEqual(cfg["backup_directory_path"], str(self.path("var/lib/stash/backups")))
        self.assertNotIn("ffmpeg_path", cfg)
        self.assertNotIn("ffprobe_path", cfg)
        self.assertEqual(cfg["username"], "admin")
        self.assertRegex(cfg["password"], r"^\$2[ab]\$10\$")
        self.assertRegex(cfg["jwt_secret_key"], r"^[0-9a-f]{32}$")
        self.assertRegex(cfg["session_store_key"], r"^[0-9a-f]{32}$")
        try:
            import bcrypt
            self.assertTrue(bcrypt.checkpw(b"bootstrap-password", cfg["password"].encode("ascii")))
        except ImportError:
            pass

        for relative, mode in (
            ("etc/stash", 0o750),
            ("var/lib/stash", 0o750),
            ("etc/stash/stash.env", 0o640),
            ("var/lib/stash/config.yml", 0o640),
            ("opt/stash", 0o755),
            ("opt/stash/stash", 0o755),
            ("opt/stash/.af-version", 0o644),
            ("etc/systemd/system/af-stash.service", 0o644),
        ):
            self.assertEqual(self.path(relative).stat().st_mode & 0o777, mode, relative)

        unit = self.path("etc/systemd/system/af-stash.service").read_text()
        for expected in (
            "User=stash",
            "Group=stash",
            f"WorkingDirectory={self.path('var/lib/stash')}",
            f"EnvironmentFile={self.path('etc/stash/stash.env')}",
            f"ExecStart={self.path('opt/stash/stash')} --config {self.path('var/lib/stash/config.yml')} --nobrowser",
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "MemoryDenyWriteExecute=yes",
            "CapabilityBoundingSet=",
            f"ReadWritePaths={self.path('var/lib/stash')}",
        ):
            self.assertIn(expected, unit)

        self.assertEqual(self.receipt(), "0.32.1")
        self.assertTrue(self.fixture.lock.exists())

        downloads = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "/releases/download/" in arg]
        self.assertIn("https://github.com/stashapp/stash/releases/download/v0.32.1/stash-linux", downloads)
        probes = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "127.0.0.1:9999" in arg]
        self.assertTrue(any(url.endswith("/healthz") for url in probes), probes)

        for sink_name, content in (
            ("commands.jsonl", self.path("commands.jsonl").read_text()),
            ("stdout", result.stdout),
            ("stderr", result.stderr),
            ("logfile", self.path("var/log/aetherflow/install-stash.log").read_text()),
        ):
            self.assertNotIn("bootstrap-password", content, f"Password leaked into {sink_name}")
            self.assertNotIn(cfg["jwt_secret_key"], content, f"JWT secret leaked into {sink_name}")
            self.assertNotIn(cfg["session_store_key"], content, f"Session secret leaked into {sink_name}")

    def test_arm64_hosts_fetch_arm64v8_binary(self):
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            dpkg_stub = directory / "dpkg"
            dpkg_stub.write_text(
                dpkg_stub.read_text().replace(
                    "print('amd64' if '--print-architecture' in arguments else '')",
                    "print('arm64' if '--print-architecture' in arguments else '')",
                    1,
                )
            )
        self.install(AF_FIXTURE_VERSION="0.32.1")
        downloads = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "/releases/download/" in arg]
        self.assertIn("https://github.com/stashapp/stash/releases/download/v0.32.1/stash-linux-arm64v8", downloads)

    def test_update_merges_config_and_preserves_operator_settings_and_credentials(self):
        self.install(AF_FIXTURE_VERSION="0.31.1")
        cfg = self.config()
        orig_jwt = cfg["jwt_secret_key"]
        orig_session = cfg["session_store_key"]
        cfg["username"] = "operator-user"
        cfg["password"] = "$2b$10$operatorcustomhashvalue000000000000000000000000000000"
        cfg["stash"] = [{"path": "/srv/media/videos", "excludevideo": False}]
        cfg["external_host"] = "https://stash.example.test"
        cfg["max_upload_size"] = 2048
        self.path("var/lib/stash/config.yml").write_text(yaml.safe_dump(cfg, sort_keys=False))

        self.install("update", AF_FIXTURE_VERSION="0.32.1")
        self.assertEqual(self.receipt(), "0.32.1")
        updated = self.config()
        self.assertEqual(updated["username"], "operator-user")
        self.assertEqual(updated["password"], "$2b$10$operatorcustomhashvalue000000000000000000000000000000")
        self.assertEqual(updated["jwt_secret_key"], orig_jwt)
        self.assertEqual(updated["session_store_key"], orig_session)
        self.assertEqual(updated["stash"], [{"path": "/srv/media/videos", "excludevideo": False}])
        self.assertEqual(updated["external_host"], "https://stash.example.test")
        self.assertEqual(updated["max_upload_size"], 2048)

    def test_port_reassignment_preserves_bind_host_and_updates_env_and_yaml(self):
        self.install(AF_FIXTURE_VERSION="0.32.1", AF_BIND_ADDRESS="[::1]")
        self.install("reinstall", port=19999, AF_FIXTURE_VERSION="0.32.1")
        self.assertEqual(self.env()["STASH_HOST"], "[::1]")
        self.assertEqual(self.env()["STASH_PORT"], "19999")
        cfg = self.config()
        self.assertEqual(cfg["host"], "[::1]")
        self.assertEqual(cfg["port"], 19999)
        probes = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "[::1]:19999" in arg]
        self.assertTrue(any(url == "http://[::1]:19999/healthz" for url in probes), probes)

    def test_target_version_pin_and_validation_and_checksum_failures(self):
        self.install(AF_TARGET_VERSION="0.31.1")
        self.assertEqual(self.receipt(), "0.31.1")
        downloads = [arg for cmd in self.commands() if cmd and cmd[0] == "curl" for arg in cmd[1:] if "/releases/download/" in arg]
        self.assertIn("https://github.com/stashapp/stash/releases/download/v0.31.1/stash-linux", downloads)

        for port in (80, 70000):
            with self.subTest(port=port):
                failed = self.fixture.run("install", port=port)
                self.assertNotEqual(failed.returncode, 0)
                self.assertEqual(self.receipt(), "0.31.1")

        for extra_env in (
            {"AF_TARGET_VERSION": "latest_develop"},
            {"AF_TARGET_VERSION": "0.32.1;id"},
            {"AF_TARGET_VERSION": "../evil"},
            {"AF_BIND_ADDRESS": "127.0.0.1;id"},
            {"AF_UPDATE_CHANNEL": "invalid-channel"},
            {"AF_FIXTURE_FAILURE": "checksum"},
            {"AF_FIXTURE_FAILURE": "corrupt-checksum"},
            {"AF_FIXTURE_FAILURE": "archive"},
            {"AF_FIXTURE_FAILURE": "prerelease"},
            {"AF_FIXTURE_FAILURE": "missing-release"},
        ):
            with self.subTest(extra_env=extra_env):
                failed = self.fixture.run("update", AF_FIXTURE_VERSION="0.32.1", **extra_env)
                self.assertNotEqual(failed.returncode, 0, extra_env)
                self.assertEqual(self.receipt(), "0.31.1")

        with InstallerFixture("stash") as fresh:
            cfg_file = fresh.root / "var/lib/stash/config.yml"
            cfg_file.parent.mkdir(parents=True, exist_ok=True)
            victim = fresh.root / "victim.txt"
            victim.write_text("untouched\n")
            cfg_file.symlink_to(victim)
            failed = fresh.run("install", AF_CERTBOT_SYNC_BIN=str(fresh.root / "missing-certbot-sync"))
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(fresh.lock.exists())
            self.assertEqual(victim.read_text(), "untouched\n")

        with InstallerFixture("stash") as armhf_fx:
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
            self.assertIn("Unsupported architecture for Stash: armhf", failed.stderr + failed.stdout)
            self.assertFalse(armhf_fx.lock.exists())

    def test_readiness_failure_on_update_rolls_back_binary_config_receipt_and_sqlite_db(self):
        self.install(AF_FIXTURE_VERSION="0.31.1")
        binary = self.path("opt/stash/stash")
        binary.write_bytes(b"previous-stash-binary\n")
        db_file = self.path("var/lib/stash/stash-go.sqlite")
        db_file.write_text("schema-v85\n")
        original_cfg = self.path("var/lib/stash/config.yml").read_text()
        original_env = self.path("etc/stash/stash.env").read_text()

        failed = self.fixture.run(
            "update",
            AF_FIXTURE_VERSION="0.32.1",
            AF_FIXTURE_FAILURE="readiness",
            AF_FIXTURE_MIGRATION_STATE="var/lib/stash/stash-go.sqlite",
            AF_FIXTURE_MIGRATION_RUNTIME="opt/stash/stash",
            AF_READINESS_ATTEMPTS="1",
            AF_BIND_ADDRESS="127.0.0.2",
        )
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("did not become ready", failed.stderr + failed.stdout)
        self.assertTrue(self.path("migration-writes.jsonl").is_file())
        self.assertEqual(self.receipt(), "0.31.1")
        self.assertEqual(binary.read_bytes(), b"previous-stash-binary\n")
        self.assertEqual(db_file.read_text(), "schema-v85\n")
        self.assertEqual(self.path("var/lib/stash/config.yml").read_text(), original_cfg)
        self.assertEqual(self.path("etc/stash/stash.env").read_text(), original_env)

    def test_graphql_migration_helper_handles_login_migrate_apikey_and_failures(self):
        installer_src = (matrix.ROOT / "packages/package/install/installpackage-stash").read_text()
        helper_blocks = [
            block for block in re.findall(r"<<'PYEOF'\n(.*?)\nPYEOF", installer_src, re.DOTALL)
            if "urllib.request" in block
        ]
        self.assertEqual(len(helper_blocks), 1)
        helper_code = helper_blocks[0]

        def run_helper(cfg_dict, state, env_extra=None):
            recorded = {"logins": 0, "migrates": 0, "polls": 0}

            class Handler(http.server.BaseHTTPRequestHandler):
                def do_POST(self):
                    length = int(self.headers.get("Content-Length", "0"))
                    body = self.rfile.read(length).decode("utf-8")
                    if self.path == "/login":
                        recorded["logins"] += 1
                        form = urllib.parse.parse_qs(body)
                        user = (form.get("username") or [""])[0]
                        pw = (form.get("password") or [""])[0]
                        if user == state["user"] and pw == state["pass"]:
                            self.send_response(200)
                            self.send_header("Set-Cookie", "session=valid-stash-cookie; Path=/")
                            self.end_headers()
                            return
                        self.send_response(401)
                        self.end_headers()
                        return
                    if self.path == "/graphql":
                        cookie = self.headers.get("Cookie", "")
                        apikey = self.headers.get("ApiKey", "")
                        authed = (
                            (not state.get("require_auth", True))
                            or ("session=valid-stash-cookie" in cookie)
                            or (state.get("api_key") and apikey == state["api_key"])
                        )
                        if not authed:
                            self.send_response(401)
                            self.end_headers()
                            return
                        payload = json.loads(body)
                        q = payload.get("query", "")
                        if "mutation" in q and "migrate(" in q:
                            recorded["migrates"] += 1
                            resp = {"data": {"migrate": "7"}}
                        elif "findJob(" in q:
                            recorded["polls"] += 1
                            if state.get("fail_job"):
                                resp = {
                                    "data": {
                                        "systemStatus": {"status": "NEEDS_MIGRATION", "databaseSchema": 85, "appSchema": 86},
                                        "findJob": {"id": "7", "status": "FAILED", "error": "migration boom"},
                                    }
                                }
                            else:
                                state["status"] = "OK"
                                resp = {
                                    "data": {
                                        "systemStatus": {"status": "OK", "databaseSchema": 86, "appSchema": 86},
                                        "findJob": {"id": "7", "status": "FINISHED", "error": None},
                                    }
                                }
                        else:
                            resp = {
                                "data": {
                                    "systemStatus": {
                                        "status": state["status"],
                                        "databaseSchema": 85 if state["status"] == "NEEDS_MIGRATION" else 86,
                                        "appSchema": 86,
                                    }
                                }
                            }
                        raw = json.dumps(resp).encode("utf-8")
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(raw)))
                        self.end_headers()
                        self.wfile.write(raw)
                        return
                    self.send_response(404)
                    self.end_headers()

                def log_message(self, fmt, *args):
                    pass

            srv = http.server.HTTPServer(("127.0.0.1", 0), Handler)
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                with tempfile.NamedTemporaryFile("w", suffix=".yml", delete=False) as tf:
                    yaml.safe_dump(cfg_dict, tf)
                    cfg_file = tf.name
                env = {
                    **os.environ,
                    "AF_STASH_BASE_URL": f"http://127.0.0.1:{srv.server_address[1]}",
                    "AF_STASH_CONFIG_FILE": cfg_file,
                    "AF_STASH_PASS_PRIMARY": "secret-master-pass",
                    "AF_STASH_PASS_MASTER": "secret-master-pass",
                    "AF_STASH_PASS_DERIVED": "derived-pass",
                    "AF_STASH_PASS_OVERRIDE": "",
                    **(env_extra or {}),
                }
                proc = subprocess.run([sys.executable, "-I", "-"], input=helper_code, env=env, text=True, capture_output=True, timeout=15)
                os.unlink(cfg_file)
                return proc, recorded
            finally:
                srv.shutdown()
                srv.server_close()

        # 1. NEEDS_MIGRATION -> login -> migrate -> poll -> OK
        res, rec = run_helper(
            {"username": "admin", "password": "$2b$10$fakehash"},
            {"user": "admin", "pass": "secret-master-pass", "status": "NEEDS_MIGRATION"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(rec, {"logins": 1, "migrates": 1, "polls": 1})
        self.assertNotIn("secret-master-pass", res.stdout + res.stderr)

        # 2. Already OK -> login only, no migrate mutation
        res, rec = run_helper(
            {"username": "admin", "password": "$2b$10$fakehash"},
            {"user": "admin", "pass": "secret-master-pass", "status": "OK"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(rec, {"logins": 1, "migrates": 0, "polls": 0})

        # 3. ApiKey configured in config.yml -> uses ApiKey header without /login
        res, rec = run_helper(
            {"username": "admin", "password": "$2b$10$fakehash", "api_key": "test-api-key"},
            {"user": "admin", "pass": "different-pass", "api_key": "test-api-key", "status": "NEEDS_MIGRATION"},
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(rec, {"logins": 0, "migrates": 1, "polls": 1})

        # 4. Migration job FAILED -> exits non-zero
        res, rec = run_helper(
            {"username": "admin", "password": "$2b$10$fakehash"},
            {"user": "admin", "pass": "secret-master-pass", "status": "NEEDS_MIGRATION", "fail_job": True},
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("migration boom", res.stderr)

        # 5. Auth failure -> exits non-zero without leaking password
        res, rec = run_helper(
            {"username": "admin", "password": "$2b$10$fakehash"},
            {"user": "admin", "pass": "operator-changed-it", "status": "NEEDS_MIGRATION"},
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertNotIn("secret-master-pass", res.stdout + res.stderr)

    def test_uninstall_retains_data_and_purge_removes_only_stash(self):
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            getent_stub = directory / "getent"
            getent_stub.write_text(
                getent_stub.read_text().replace(
                    "elif command == 'getent': sys.exit(2)",
                    "elif command == 'getent': sys.exit(0 if 'stash' in arguments else 2)",
                    1,
                )
            )
        unrelated = self.fixture.file("var/lib/unrelated/keep.txt", "keep-me\n")
        self.install(AF_FIXTURE_VERSION="0.32.1")
        self.fixture.file("var/lib/stash/stash-go.sqlite", "library-db\n")
        orig_cfg = self.path("var/lib/stash/config.yml").read_text()

        removed = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse(self.path("opt/stash").exists())
        self.assertFalse(self.path("etc/systemd/system/af-stash.service").exists())
        self.assertEqual(self.path("var/lib/stash/stash-go.sqlite").read_text(), "library-db\n")
        self.assertEqual(self.path("var/lib/stash/config.yml").read_text(), orig_cfg)
        self.assertTrue(self.path("etc/stash/stash.env").is_file())
        self.assertEqual([cmd for cmd in self.commands() if cmd[:1] == ["userdel"]], [])

        self.install(AF_FIXTURE_VERSION="0.32.1")
        self.assertEqual(self.path("var/lib/stash/stash-go.sqlite").read_text(), "library-db\n")

        purged = self.fixture.run("uninstall", DELETE_DATA="true")
        self.assertEqual(purged.returncode, 0, purged.stdout + purged.stderr)
        self.assertFalse(self.fixture.lock.exists())
        for relative in ("opt/stash", "etc/stash", "var/lib/stash"):
            self.assertFalse(self.path(relative).exists(), relative)
        self.assertEqual(list(self.path("opt").glob("stash.af-backup.*")), [])
        self.assertTrue([cmd for cmd in self.commands() if cmd[:2] == ["userdel", "stash"]])
        self.assertEqual(unrelated.read_text(), "keep-me\n")


if __name__ == "__main__":
    unittest.main()
