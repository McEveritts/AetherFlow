"""Outline VPN installer: OCI provenance, secret handling, retention and rollback."""
import hashlib
import io
import json
from pathlib import Path
import ssl
import subprocess
import sys
import tarfile
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from threading import Thread

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import HOST_COMMAND, InstallerFixture  # noqa: E402

FIXTURE_CERT_DER = b"fixture-outline-certificate"


def write_layer(fixture, files, links=()):
    """Replace the fixture's Outline image layer; the fake registry re-digests it."""
    with tarfile.open(fixture.root / "outline-layer.tar.gz", "w:gz") as output:
        for name, (content, mode) in files.items():
            payload = content.encode()
            entry = tarfile.TarInfo(name)
            entry.size, entry.mode = len(payload), mode
            output.addfile(entry, io.BytesIO(payload))
        for name, target in links:
            entry = tarfile.TarInfo(name)
            entry.type, entry.linkname = tarfile.SYMTYPE, target
            output.addfile(entry)


def default_layer_files():
    executable = HOST_COMMAND
    return {
        "opt/outline-server/app/main.js": ("const O=yield t.reserveFirstFreePort(9090);\n", 0o640),
        "opt/outline-server/bin/outline-ss-server": (executable, 0o750),
        "opt/outline-server/bin/prometheus": (executable, 0o750),
    }


class OutlineVpnInstallerTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("outlinevpn")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        # write_lock() detaches af-certbot-sync; never launch a host copy that
        # would outlive the test and write into the fixture during cleanup.
        run = self.fixture.run
        missing_helper = str(self.root / "usr/local/bin/af-certbot-sync")
        self.fixture.run = lambda action="install", port=None, **environment: run(
            action, port, **{"AF_CERTBOT_SYNC_BIN": missing_helper, **environment})
        # Failure paths copy the unit's journal into the install log; keep the
        # host journal out of the fixture.
        journal = self.fixture.commands / "journalctl"
        journal.write_text("#!/bin/sh\nprintf 'Error: Cannot find module main.js\\n'\n")
        journal.chmod(0o755)

    def path(self, relative):
        return self.root / relative

    def env(self):
        return dict(line.split("=", 1) for line in self.path("etc/outlinevpn/outlinevpn.env").read_text().splitlines())

    def install(self, action="install", **environment):
        result = self.fixture.run(action, **environment)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def patch_systemctl(self, injection):
        """Prepend fixture-specific behaviour to the fake systemctl."""
        marker = "if command == 'systemctl':\n"
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            path = directory / "systemctl"
            source = path.read_text()
            self.assertIn(marker, source)
            path.write_text(source.replace(marker, marker + injection, 1))

    def receipt(self):
        return self.path("opt/outlinevpn/.af-version").read_text().strip()

    def test_fresh_install_publishes_private_manager_config_without_argv_secret(self):
        self.install()
        env = self.env()
        self.assertEqual(env["SB_API_PORT"], "28441")
        self.assertRegex(env["SB_API_PREFIX"], r"^[A-Za-z0-9_-]{16,64}$")
        self.assertEqual(env["SB_STATE_DIR"], str(self.path("var/lib/outlinevpn")))
        self.assertEqual(env["AF_OUTLINE_PROMETHEUS_PORT"], "28450")
        commands = self.path("commands.jsonl").read_text()
        self.assertNotIn(env["SB_API_PREFIX"], commands, "API secret must never reach a process argument")

        fingerprint = hashlib.sha256(FIXTURE_CERT_DER).hexdigest().upper()
        manager = json.loads(self.path("etc/outlinevpn/manager-config.json").read_text())
        self.assertEqual(manager, {"apiUrl": f"https://192.0.2.2:28441/{env['SB_API_PREFIX']}", "certSha256": fingerprint})
        access = self.path("etc/outlinevpn/access.txt").read_text()
        self.assertEqual(access, f"apiUrl:{manager['apiUrl']}\ncertSha256:{fingerprint}\n")
        for relative, mode in (("etc/outlinevpn/manager-config.json", 0o600), ("etc/outlinevpn/access.txt", 0o600),
                               ("etc/outlinevpn/outlinevpn.env", 0o640), ("etc/outlinevpn/shadowbox-selfsigned.key", 0o640),
                               ("etc/outlinevpn", 0o750), ("var/lib/outlinevpn", 0o750)):
            self.assertEqual(self.path(relative).stat().st_mode & 0o777, mode, relative)

        server = json.loads(self.path("var/lib/outlinevpn/shadowbox_server_config.json").read_text())
        self.assertEqual(server, {"hostname": "192.0.2.2", "portForNewAccessKeys": 28442, "metricsEnabled": False})
        self.assertIn("reserveFirstFreePort(Number(process.env.AF_OUTLINE_PROMETHEUS_PORT)||9090)",
                      self.path("opt/outlinevpn/app/main.js").read_text())
        staged = sorted(
            str(p.relative_to(self.path("opt/outlinevpn")))
            for p in self.path("opt/outlinevpn").rglob("*")
            if p.is_file() and ".runtime" not in p.relative_to(self.path("opt/outlinevpn")).parts
        )
        self.assertEqual(staged, [".af-version", "app/main.js", "bin/outline-ss-server", "bin/outlinectl", "bin/prometheus", "package.json"])
        private_node = self.path("opt/outlinevpn/.runtime/bin/node")
        self.assertTrue(private_node.is_file() and private_node.stat().st_mode & 0o111)
        self.assertEqual(self.path("opt/outlinevpn/.runtime/.af-node-major").read_text().strip(), "22")
        for directory in ("app", "bin", ".runtime"):
            self.assertEqual(self.path("opt/outlinevpn/" + directory).stat().st_mode & 0o777, 0o755)
        self.assertTrue(self.path("opt/outlinevpn/bin/outline-ss-server").stat().st_mode & 0o111)
        unit = self.path("etc/systemd/system/af-outlinevpn.service").read_text()
        self.assertIn("User=outlinevpn", unit)
        self.assertIn(f"EnvironmentFile={self.path('etc/outlinevpn/outlinevpn.env')}", unit)
        self.assertIn(f"ExecStart={private_node} {self.path('opt/outlinevpn/app/main.js')}", unit)
        self.assertIn("KillMode=control-group", unit)
        self.assertEqual(self.receipt(), "2.1.0")
        self.assertTrue(self.fixture.lock.exists())

    def test_cli_pins_tls_before_sending_the_secret_and_lists_only_ids_and_names(self):
        observed = []

        class Handler(BaseHTTPRequestHandler):
            def handle(self):
                try:
                    super().handle()
                except (ConnectionResetError, BrokenPipeError):
                    pass

            def do_GET(self):
                observed.append(self.path)
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b'{"accessKeys":[{"id":"1","name":"laptop","accessUrl":"private"}]}')

            def log_message(self, *args):
                pass

        cert, key = self.path("cert.pem"), self.path("key.pem")
        subprocess.run(["openssl", "req", "-x509", "-nodes", "-newkey", "rsa:2048", "-days", "1",
                        "-subj", "/CN=outline-test", "-keyout", str(key), "-out", str(cert)],
                       check=True, capture_output=True)
        server = HTTPServer(("127.0.0.1", 0), Handler)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        server.socket = tls.wrap_socket(server.socket, server_side=True)
        thread = Thread(target=server.serve_forever)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)
        prefix = "privateTestPrefix123"
        command = [sys.executable, "-I", str(self.path("packages/package/assets/outlinevpn/outlinectl")), "list"]
        config = {"apiUrl": f"https://example.invalid:{server.server_port}/{prefix}", "certSha256": "0" * 64}
        manager = self.fixture.file("etc/outlinevpn/manager-config.json", json.dumps(config))
        failed = subprocess.run(command, text=True, capture_output=True)
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("fingerprint mismatch", failed.stderr)
        self.assertEqual(observed, [])
        config["certSha256"] = hashlib.sha256(ssl.PEM_cert_to_DER_cert(cert.read_text())).hexdigest()
        manager.write_text(json.dumps(config))
        result = subprocess.check_output(command, text=True)
        self.assertEqual(json.loads(result), [{"id": "1", "name": "laptop"}])
        self.assertEqual(observed, [f"/{prefix}/access-keys"])


    def test_startup_crash_loop_fails_fast_with_service_output_and_rolls_back(self):
        self.install()
        env = self.env()
        self.patch_systemctl("""    if arguments[:3] == ['show', '-p', 'NRestarts'] and os.environ.get('AF_FIXTURE_FAILURE') == 'readiness':
        counter = root / 'outline-restarts'
        count = int(counter.read_text()) + 1 if counter.exists() else 0
        counter.write_text(str(count))
        print(count)
        sys.exit(0)
""")
        result = self.fixture.run("update", AF_FIXTURE_VERSION="2.2.0", AF_FIXTURE_FAILURE="readiness")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("exits during startup and systemd keeps restarting it", result.stdout + result.stderr)
        log = self.path("var/log/aetherflow/install-outlinevpn.log").read_text()
        self.assertIn("--- last af-outlinevpn.service output ---\nError: Cannot find module main.js", log)
        # Baseline read plus three polls: no waiting out the full minute.
        self.assertEqual(self.path("outline-restarts").read_text(), "3")
        self.assertEqual(self.receipt(), "2.1.0")
        self.assertEqual(self.env(), env)

    def test_readiness_timeout_copies_service_output_into_install_log(self):
        result = self.fixture.run("install", AF_FIXTURE_FAILURE="readiness")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("did not become ready on port 28441", result.stdout + result.stderr)
        log = self.path("var/log/aetherflow/install-outlinevpn.log").read_text()
        self.assertIn("--- last af-outlinevpn.service output ---", log)
        self.assertFalse(self.path("opt/outlinevpn").exists())

    def test_layer_links_are_rejected(self):
        write_layer(self.fixture, default_layer_files(), links=(("opt/outline-server/bin/outline-ss-server-link", "/bin/sh"),))
        result = self.fixture.run("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("non-regular OCI layer entry", result.stdout + result.stderr)
        self.assertFalse(self.path("opt/outlinevpn").exists())


if __name__ == "__main__":
    unittest.main()
