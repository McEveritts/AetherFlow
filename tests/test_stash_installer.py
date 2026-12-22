"""Stash GraphQL migration helper authentication, state machine, and redaction tests."""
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

ROOT = Path(__file__).resolve().parents[1]


class StashInstallerTests(unittest.TestCase):
    def test_graphql_migration_helper_handles_login_migrate_apikey_and_failures(self):
        installer_src = (ROOT / "packages/package/install/installpackage-stash").read_text(encoding="utf-8")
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
                with tempfile.TemporaryDirectory(prefix="af-stash-cfg-") as td:
                    cfg_file = Path(td) / "config.yml"
                    cfg_file.write_text(yaml.safe_dump(cfg_dict), encoding="utf-8")
                    env = {
                        **os.environ,
                        "AF_STASH_BASE_URL": f"http://127.0.0.1:{srv.server_address[1]}",
                        "AF_STASH_CONFIG_FILE": str(cfg_file),
                        "AF_STASH_PASS_PRIMARY": "secret-master-pass",
                        "AF_STASH_PASS_MASTER": "secret-master-pass",
                        "AF_STASH_PASS_DERIVED": "derived-pass",
                        "AF_STASH_PASS_OVERRIDE": "",
                        **(env_extra or {}),
                    }
                    proc = subprocess.run(
                        [sys.executable, "-I", "-"],
                        input=helper_code,
                        env=env,
                        text=True,
                        capture_output=True,
                        timeout=15,
                    )
                    return proc, recorded
            finally:
                srv.shutdown()
                t.join(timeout=5)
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


if __name__ == "__main__":
    unittest.main()
