"""Trilium Notes loopback password bootstrap security and idempotency tests."""
import http.server
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import threading
import unittest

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
        self.thread.join(timeout=5)
        self.server.server_close()


class TriliumInstallerTests(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
