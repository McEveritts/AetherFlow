"""Tests for seed_jellyfin_master_user (Emby + Jellyfin completion & existing-install handling)."""

import http.server
import json
import os
from pathlib import Path
import re
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions  # noqa: E402


def emby_public_info(port=8097):
    """Exact Emby 4.10.3.0 / 4.11.0.27 PublicSystemInfo shape (never includes StartupWizardCompleted)."""
    return {
        "LocalAddress": f"http://127.0.0.1:{port}",
        "LocalAddresses": [f"http://127.0.0.1:{port}"],
        "RemoteAddresses": [],
        "ServerName": "aether",
        "Version": "4.10.3.0",
        "Id": "0123456789abcdef",
        "WanAddress": None,
    }


def jellyfin_public_info(completed):
    """Jellyfin PublicSystemInfo shape (includes StartupWizardCompleted)."""
    return {
        "StartupWizardCompleted": completed,
        "ServerName": "jellyfin",
        "Version": "10.10.7",
        "Id": "fedcba9876543210",
    }


class _ReusableThreadingHTTPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


class _MockMediaServer:
    """In-process loopback HTTP server modeling Emby and Jellyfin startup & auth endpoints."""

    def __init__(
        self,
        *,
        server_type="jellyfin",
        initial_completed=False,
        post_complete_script=None,
        post_complete_auth_script=None,
        initial_credentials=None,
        placeholder_polls=0,
        probe_status_override=None,
        hang_initial_public=False,
        hang_event=None,
    ):
        self.lock = threading.Lock()
        self.server_type = server_type
        self.initial_completed = initial_completed
        self.completed = bool(initial_completed)
        self.completed_posted = False
        self.post_complete_script = list(post_complete_script or [])
        self.post_complete_auth_script = list(post_complete_auth_script or [])
        self.post_complete_polls = 0
        self.post_complete_auth_polls = 0
        self.credentials = dict(initial_credentials or {})
        self.placeholder_polls = int(placeholder_polls)
        self.probe_status_override = probe_status_override
        self.hang_initial_public = bool(hang_initial_public)
        self.logouts = 0
        self.hang_event = hang_event
        self.requests = []
        self._server = None
        self._thread = None
        self.port = 0

    def start(self):
        parent = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format, *args):  # noqa: A002
                pass

            def _read_json(self):
                length = int(self.headers.get("Content-Length") or "0")
                raw = self.rfile.read(length) if length > 0 else b""
                return json.loads(raw.decode("utf-8")) if raw else None

            def _send_bytes(self, status, payload, content_type="application/json"):
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(payload)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(payload)

            def _is_emby_shape(self):
                return parent.server_type == "emby" or parent.initial_completed is None

            def _handle(self, method):
                body = self._read_json()
                if self._is_emby_shape():
                    token_hdr = self.headers.get("X-Emby-Token")
                    auth_hdr = self.headers.get("X-Emby-Authorization")
                else:  # Jellyfin 12.4 (EnableLegacyAuthorization=false) ignores X-Emby-* headers
                    std = self.headers.get("Authorization") or ""
                    auth_hdr = std if std.startswith("MediaBrowser ") and 'Client="' in std else None
                    m = re.search(r'Token="([^"]*)"', std)
                    token_hdr = m.group(1) if m else None
                action = None
                with parent.lock:
                    parent.requests.append({
                        "method": method,
                        "path": self.path,
                        "body": body,
                        "has_auth_header": bool(auth_hdr),
                        "has_token_header": bool(token_hdr),
                    })
                    emby_shape = self._is_emby_shape()

                    if self.path == "/System/Info/Public" and method == "GET":
                        if not parent.completed_posted:
                            if parent.hang_initial_public:
                                action = ("hang",)
                            else:
                                if parent.placeholder_polls > 0 and not emby_shape:
                                    payload = jellyfin_public_info(False)
                                else:
                                    payload = emby_public_info(parent.port) if emby_shape else jellyfin_public_info(parent.completed)
                                self._send_bytes(200, json.dumps(payload).encode("utf-8"))
                                return
                        if action is None:
                            idx = parent.post_complete_polls
                            parent.post_complete_polls += 1
                            if parent.post_complete_script:
                                action = (
                                    parent.post_complete_script[idx]
                                    if idx < len(parent.post_complete_script)
                                    else parent.post_complete_script[-1]
                                )
                            else:
                                payload = emby_public_info(parent.port) if emby_shape else jellyfin_public_info(parent.completed)
                                self._send_bytes(200, json.dumps(payload).encode("utf-8"))
                                return

                    elif self.path.startswith("/Startup/") and parent.placeholder_polls > 0:
                        parent.placeholder_polls -= 1
                        self._send_bytes(503, b"<html><body>Server starting</body></html>", content_type="text/html")
                        return

                    elif self.path == "/Startup/Complete" and method == "POST":
                        if parent.completed:
                            self._send_bytes(401, b'{"error":"Unauthorized"}')
                            return
                        parent.completed = True
                        parent.completed_posted = True
                        self._send_bytes(204, b"")
                        return

                    elif self.path == "/Startup/User" and method == "GET":
                        if parent.completed:
                            self._send_bytes(401, b'{"error":"Unauthorized"}')
                            return
                        self._send_bytes(200, json.dumps({"Name": ""}).encode("utf-8"))
                        return

                    elif self.path == "/Startup/User" and method == "POST":
                        if parent.completed:
                            self._send_bytes(401, b'{"error":"Unauthorized"}')
                            return
                        if isinstance(body, dict) and body.get("Name"):
                            parent.credentials[body["Name"]] = body.get("Password", "")
                        self._send_bytes(204, b"")
                        return

                    elif self.path == "/Startup/Configuration" and method == "GET":
                        if parent.probe_status_override is not None:
                            self._send_bytes(int(parent.probe_status_override), b'{"error":"probe override"}')
                            return
                        if parent.completed:
                            self._send_bytes(401, b'{"error":"Unauthorized"}')
                            return
                        self._send_bytes(200, json.dumps({
                            "UICulture": "en-US",
                            "MetadataCountryCode": "US",
                            "PreferredMetadataLanguage": "en",
                        }).encode("utf-8"))
                        return

                    elif self.path in ("/Startup/Configuration", "/Startup/RemoteAccess") and method == "POST":
                        if parent.completed:
                            self._send_bytes(401, b'{"error":"Unauthorized"}')
                            return
                        self._send_bytes(204, b"")
                        return

                    elif self.path == "/Users/AuthenticateByName" and method == "POST":
                        if parent.completed_posted:
                            idx = parent.post_complete_auth_polls
                            parent.post_complete_auth_polls += 1
                            if parent.post_complete_auth_script:
                                action = (
                                    parent.post_complete_auth_script[idx]
                                    if idx < len(parent.post_complete_auth_script)
                                    else parent.post_complete_auth_script[-1]
                                )
                        if action is None:
                            if not auth_hdr:
                                self._send_bytes(401 if self._is_emby_shape() else 400, b'{"error":"Missing client authorization"}')
                                return
                            if (
                                isinstance(body, dict)
                                and body.get("Username") in parent.credentials
                                and parent.credentials[body["Username"]] == body.get("Pw")
                            ):
                                self._send_bytes(200, json.dumps({
                                    "AccessToken": "test-token",
                                    "User": {"Id": "user-1"},
                                    "ServerId": "0123456789abcdef",
                                }).encode("utf-8"))
                            else:
                                self._send_bytes(401, b'{"error":"Invalid username or password entered."}')
                            return

                    elif self.path == "/Users/user-1/Password" and method == "POST":
                        if token_hdr != "test-token":
                            self._send_bytes(401, b'{"error":"Unauthorized"}')
                            return
                        if isinstance(body, dict) and "NewPw" in body:
                            parent.credentials["master-test-user"] = body["NewPw"]
                        self._send_bytes(204, b"")
                        return

                    elif self.path == "/Sessions/Logout" and method == "POST":
                        if token_hdr != "test-token":
                            self._send_bytes(401, b'{"error":"Unauthorized"}')
                            return
                        parent.logouts += 1
                        self._send_bytes(204, b"")
                        return

                    else:
                        self._send_bytes(404, b'{"error":"not found"}')
                        return

                kind = action[0]
                if kind == "hang":
                    if parent.hang_event is not None:
                        parent.hang_event.wait(timeout=5.0)
                    return
                if kind == "auth_check":
                    with parent.lock:
                        ok = (
                            bool(auth_hdr)
                            and isinstance(body, dict)
                            and body.get("Username") in parent.credentials
                            and parent.credentials[body["Username"]] == body.get("Pw")
                        )
                    if ok:
                        self._send_bytes(200, json.dumps({
                            "AccessToken": "test-token",
                            "User": {"Id": "user-1"},
                            "ServerId": "0123456789abcdef",
                        }).encode("utf-8"))
                    else:
                        self._send_bytes(401, b'{"error":"Invalid username or password entered."}')
                    return
                if kind == "json":
                    _, status, data = action
                    self._send_bytes(status, json.dumps(data).encode("utf-8"))
                    return
                if kind == "raw":
                    _, status, raw_bytes = action
                    self._send_bytes(status, raw_bytes)
                    return
                self._send_bytes(500, b"unknown action")

            def do_GET(self):
                self._handle("GET")

            def do_POST(self):
                self._handle("POST")

        self._server = _ReusableThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        self._thread.start()
        return self.port

    def close(self):
        if self.hang_event is not None:
            self.hang_event.set()
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server = None
        if self._thread is not None:
            self._thread.join(timeout=5.0)
            self._thread = None


class SeedJellyfinMasterUserTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(dir="/var/tmp", prefix="af-seed-jellyfin-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        os.chmod(self.root, 0o755)
        self.log_dir = self.root / "var/log/aetherflow"
        self.log_dir.mkdir(parents=True, exist_ok=True)
        for p in (self.root / "var", self.root / "var/log", self.log_dir):
            os.chmod(p, 0o755)
        self.logfile = self.log_dir / "install-media.log"
        self.helpers_src = common_functions("seed_jellyfin_master_user")


    def _run_seed(self, port, *, server_kind=None, extra_path=None, env_overrides=None, timeout=15):
        preamble = (
            "set -euo pipefail\n"
            'print_error() { printf "ERROR: %s\\n" "$*" >&2; }\n'
            'log_info() { printf "%s\\n" "$*"; }\n'
            'log_warn() { printf "%s\\n" "$*" >&2; }\n'
        )
        call_line = f'seed_jellyfin_master_user "{port}" "{server_kind}"' if server_kind is not None else f'seed_jellyfin_master_user "{port}"'
        script = preamble + "\n" + self.helpers_src + f"\n{call_line}\n"
        env = {
            **os.environ,
            "TEST_ROOT": str(self.root),
            "LOGFILE": str(self.logfile),
            "MASTER_USER": "master-test-user",
            "MASTER_PASS": "master-test-password",
        }
        # Strip proxy env vars so loopback requests never route through a host proxy.
        for proxy_key in ("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"):
            env.pop(proxy_key, None)
        if extra_path:
            env["PATH"] = f"{extra_path}:{env.get('PATH', '')}"
        if env_overrides:
            env.update(env_overrides)
        return subprocess.run(
            ["bash", "-c", script],
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )

    def _log_text(self):
        return self.logfile.read_text(encoding="utf-8") if self.logfile.exists() else ""

    # ── Emby-shaped tests (no StartupWizardCompleted in /System/Info/Public) ──

    def test_emby_fresh_install_confirms_via_signin_and_logs_out(self):
        for label, arg_kind in (("explicit_emby_arg", "emby"), ("inferred_from_emby_public_shape", None)):
            with self.subTest(label=label):
                self.logfile.unlink(missing_ok=True)
                server = _MockMediaServer(server_type="emby", initial_completed=False)
                port = server.start()
                try:
                    result = self._run_seed(
                        port,
                        server_kind=arg_kind,
                        env_overrides={
                            "AF_SEED_COMPLETE_TIMEOUT": "5",
                            "AF_SEED_COMPLETE_INTERVAL": "0.02",
                        },
                    )
                    log_text = self._log_text()
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr + log_text)
                    self.assertEqual(server.post_complete_auth_polls, 1)
                    self.assertEqual(server.post_complete_polls, 0)
                    self.assertEqual(server.logouts, 1)
                    self.assertEqual(server.credentials.get("master-test-user"), "master-test-password")
                    paths = [(r["method"], r["path"]) for r in server.requests]
                    self.assertIn(("POST", "/Startup/Complete"), paths)
                    self.assertIn(("POST", "/Users/AuthenticateByName"), paths)
                    self.assertIn(("POST", "/Sessions/Logout"), paths)
                    combined = result.stdout + result.stderr + log_text
                    self.assertNotIn("master-test-password", combined)
                    self.assertNotIn("test-token", combined)
                finally:
                    server.close()


    # ── Round-4 fixes: NIT-2 (port-closed gap), NIT-4 (total timeout), NIT-5 (Jellyfin sign-in) ──


    # ── Jellyfin-shaped tests (StartupWizardCompleted in /System/Info/Public) ──


    # ── Round-3 fixes: MAJ-1, MIN-2, MIN-3, NIT-4, NIT-5 ──────────────────────


    def test_fresh_install_refuses_already_completed_server(self):
        # MIN-3: if a LAN peer completed /Startup/* before seeding ran on a fresh install,
        # both Emby and Jellyfin must fail closed instead of reporting success.
        for server_type in ("emby", "jellyfin"):
            for keep in ("0", "1"):
                with self.subTest(server_type=server_type, keep_secrets=keep):
                    self.logfile.unlink(missing_ok=True)
                    server = _MockMediaServer(
                        server_type=server_type,
                        initial_completed=True,
                        initial_credentials={"attacker": "attacker-password"},
                    )
                    port = server.start()
                    try:
                        result = self._run_seed(
                            port,
                            server_kind=server_type,
                            env_overrides={
                                "AF_SEED_FRESH_DATA": "1",
                                "AF_KEEP_EXISTING_SECRETS": keep,
                            },
                        )
                        log_text = self._log_text()
                        self.assertEqual(result.returncode, 1)
                        self.assertIn("Initial setup was already completed on a fresh install", log_text)
                        self.assertEqual(server.credentials, {"attacker": "attacker-password"})
                        posts = [r for r in server.requests if r["method"] == "POST"]
                        self.assertEqual(posts, [])
                    finally:
                        server.close()


    def test_emby_signin_caps_consecutive_401_retries_below_lockout_threshold(self):
        # NIT-4: cap consecutive 401 retries at 3 (< Emby's 5-failure 1-minute lockout).
        with self.subTest(case="stops_at_3_consecutive_401s_well_before_long_deadline"):
            self.logfile.unlink(missing_ok=True)
            server = _MockMediaServer(
                server_type="emby",
                initial_completed=False,
                post_complete_auth_script=[("json", 401, {"error": "Invalid username or password entered."})],
            )
            port = server.start()
            try:
                started = time.monotonic()
                result = self._run_seed(
                    port,
                    server_kind="emby",
                    env_overrides={
                        "AF_SEED_COMPLETE_TIMEOUT": "30",
                        "AF_SEED_COMPLETE_INTERVAL": "0.02",
                    },
                )
                elapsed = time.monotonic() - started
                self.assertEqual(result.returncode, 1)
                self.assertIn("Server did not confirm completion of initial setup", self._log_text())
                self.assertEqual(server.post_complete_auth_polls, 3)
                self.assertLess(elapsed, 5.0)
            finally:
                server.close()

        with self.subTest(case="succeeds_after_two_transient_401s"):
            self.logfile.unlink(missing_ok=True)
            server = _MockMediaServer(
                server_type="emby",
                initial_completed=False,
                post_complete_auth_script=[
                    ("json", 401, {"error": "not ready"}),
                    ("json", 401, {"error": "not ready"}),
                    ("auth_check",),
                ],
            )
            port = server.start()
            try:
                result = self._run_seed(
                    port,
                    server_kind="emby",
                    env_overrides={
                        "AF_SEED_COMPLETE_TIMEOUT": "5",
                        "AF_SEED_COMPLETE_INTERVAL": "0.02",
                    },
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr + self._log_text())
                self.assertEqual(server.post_complete_auth_polls, 3)
                self.assertEqual(server.logouts, 1)
            finally:
                server.close()


    # ── Round-4 fixes: NIT-2 (port-closed gap), NIT-4 (total timeout), NIT-5 (Jellyfin sign-in) ──


    def test_jellyfin_fresh_install_confirms_via_signin_and_logs_out(self):
        # NIT-5: fresh Jellyfin install confirms seeded credentials via POST /Users/AuthenticateByName
        # using AF_CONFIG_USER and seeded password, then logs out.
        server = _MockMediaServer(
            server_type="jellyfin",
            initial_completed=False,
            post_complete_script=[("json", 200, jellyfin_public_info(True))],
        )
        port = server.start()
        self.addCleanup(server.close)

        result = self._run_seed(
            port,
            server_kind="jellyfin",
            env_overrides={
                "AF_CONFIG_USER": "custom-jf-admin",
                "AF_CONFIG_PASS": "explicit-jf-password",
                "AF_SEED_FRESH_DATA": "1",
                "AF_SEED_COMPLETE_TIMEOUT": "5",
                "AF_SEED_COMPLETE_INTERVAL": "0.02",
            },
        )
        log_text = self._log_text()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + log_text)
        self.assertEqual(server.post_complete_polls, 1)
        self.assertEqual(server.post_complete_auth_polls, 1)
        self.assertEqual(server.logouts, 1)
        auth_reqs = [r for r in server.requests if r["path"] == "/Users/AuthenticateByName"]
        self.assertEqual(len(auth_reqs), 1)
        self.assertEqual(auth_reqs[0]["body"], {"Username": "custom-jf-admin", "Pw": "explicit-jf-password"})
        combined = result.stdout + result.stderr + log_text
        for secret in ("master-test-password", "explicit-jf-password", "test-token"):
            self.assertNotIn(secret, combined)


if __name__ == "__main__":
    unittest.main()
