"""Outline VPN outlinectl CLI: TLS certificate pinning and secret redaction."""
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import ssl
import subprocess
import sys
import tempfile
from threading import Thread
import unittest

ROOT = Path(__file__).resolve().parents[1]
OUTLINECTL_SRC = ROOT / "packages/package/assets/outlinevpn/outlinectl"


class OutlineVpnInstallerTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-outline-cli-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        self.manager_config = self.root / "etc/outlinevpn/manager-config.json"
        self.manager_config.parent.mkdir(parents=True, exist_ok=True)
        self.outlinectl = self.root / "outlinectl"
        self.outlinectl.write_text(
            OUTLINECTL_SRC.read_text(encoding="utf-8").replace(
                "/etc/outlinevpn/manager-config.json",
                str(self.manager_config),
            ),
            encoding="utf-8",
        )
        self.outlinectl.chmod(0o755)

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

        cert, key = self.root / "cert.pem", self.root / "key.pem"
        subprocess.run(
            [
                "openssl", "req", "-x509", "-nodes", "-newkey", "rsa:2048", "-days", "1",
                "-subj", "/CN=outline-test", "-keyout", str(key), "-out", str(cert),
            ],
            check=True,
            capture_output=True,
        )
        server = HTTPServer(("127.0.0.1", 0), Handler)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        server.socket = tls.wrap_socket(server.socket, server_side=True)
        thread = Thread(target=server.serve_forever)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join, 5)
        self.addCleanup(server.shutdown)
        prefix = "privateTestPrefix123"
        command = [sys.executable, "-I", str(self.outlinectl), "list"]
        config = {"apiUrl": f"https://example.invalid:{server.server_port}/{prefix}", "certSha256": "0" * 64}
        self.manager_config.write_text(json.dumps(config), encoding="utf-8")
        failed = subprocess.run(command, text=True, capture_output=True)
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("fingerprint mismatch", failed.stderr)
        self.assertEqual(observed, [])
        config["certSha256"] = hashlib.sha256(ssl.PEM_cert_to_DER_cert(cert.read_text())).hexdigest()
        self.manager_config.write_text(json.dumps(config), encoding="utf-8")
        result = subprocess.check_output(command, text=True)
        self.assertEqual(json.loads(result), [{"id": "1", "name": "laptop"}])
        self.assertEqual(observed, [f"/{prefix}/access-keys"])


if __name__ == "__main__":
    unittest.main()
