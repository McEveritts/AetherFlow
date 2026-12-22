"""Tests for seed_jellyfin_master_user (Emby + Jellyfin completion & existing-install handling)."""

import http.server
import json
import os
from pathlib import Path
import re
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, common_functions  # noqa: E402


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


FAKE_PYTHON_HTTP = r'''#!/usr/bin/python3
import io
import json
import os
from pathlib import Path
import sys
from unittest.mock import patch
import urllib.error

args = sys.argv[1:]
while args and args[0].startswith("-") and args[0] != "-":
    args = args[1:]
if not (len(args) == 2 and args[0] == "-" and args[1].isdigit()):
    os.execv("/usr/bin/python3", ["/usr/bin/python3", *sys.argv[1:]])

root = Path(os.environ["TEST_ROOT"])
state_path = root / "mock-http-state.json"
req_log = root / "http-requests.jsonl"


def _http_error(url, code, body=b""):
    return urllib.error.HTTPError(url, code, f"HTTP {code}", {}, io.BytesIO(body))


def open_request(request, timeout=None):
    state = json.loads(state_path.read_text(encoding="utf-8"))
    method = request.get_method()
    path = "/" + request.full_url.split("127.0.0.1:", 1)[1].split("/", 1)[1]
    body = json.loads(request.data.decode("utf-8")) if request.data else None
    with req_log.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({
            "method": method,
            "path": path,
            "timeout": timeout,
            "body_keys": sorted(body.keys()) if isinstance(body, dict) else None,
        }) + "\n")

    server_type = state.get("server_type", "jellyfin")
    completed = bool(state.get("completed", False))

    if path == "/Startup/Complete" and method == "POST":
        if server_type == "emby" and completed:
            raise _http_error(request.full_url, 401, b"Unauthorized")
        state["completed"] = True
        state["completed_posted"] = True
        state_path.write_text(json.dumps(state), encoding="utf-8")
        return io.BytesIO(b"")

    if path == "/Startup/User" and method == "POST":
        if server_type == "emby" and completed:
            raise _http_error(request.full_url, 401, b"Unauthorized")
        creds = state.setdefault("credentials", {})
        if isinstance(body, dict) and body.get("Name"):
            creds[body["Name"]] = body.get("Password", "")
        state_path.write_text(json.dumps(state), encoding="utf-8")
        return io.BytesIO(b"{}")

    if path in ("/Startup/Configuration", "/Startup/User", "/Startup/RemoteAccess"):
        if server_type == "emby" and completed:
            raise _http_error(request.full_url, 401, b"Unauthorized")
        if path == "/Startup/User" and method == "GET":
            return io.BytesIO(json.dumps({"Name": ""}).encode("utf-8"))
        if path == "/Startup/Configuration" and method == "GET":
            return io.BytesIO(json.dumps({"UICulture": "en-US"}).encode("utf-8"))
        return io.BytesIO(b"{}")

    if path == "/System/Info/Public" and method == "GET":
        if server_type == "emby":
            if state.get("completed_posted"):
                state["post_complete_public_polls"] = state.get("post_complete_public_polls", 0) + 1
                state_path.write_text(json.dumps(state), encoding="utf-8")
            return io.BytesIO(json.dumps({
                "LocalAddress": "http://127.0.0.1:8097",
                "LocalAddresses": ["http://127.0.0.1:8097"],
                "RemoteAddresses": [],
                "ServerName": "aether",
                "Version": "4.10.3.0",
                "Id": "0123456789abcdef",
                "WanAddress": None,
            }).encode("utf-8"))
        if not state.get("completed_posted"):
            return io.BytesIO(json.dumps({"StartupWizardCompleted": completed}).encode("utf-8"))
        idx = state.get("post_complete_polls", 0)
        state["post_complete_polls"] = idx + 1
        state_path.write_text(json.dumps(state), encoding="utf-8")
        script = state.get("post_complete_script") or []
        action = script[idx] if idx < len(script) else (script[-1] if script else ["true"])
        kind = action[0]
        if kind == "connrefused":
            raise urllib.error.URLError(ConnectionRefusedError(111, "Connection refused"))
        if kind == "false":
            return io.BytesIO(json.dumps({"StartupWizardCompleted": False}).encode("utf-8"))
        if kind == "true":
            return io.BytesIO(json.dumps({"StartupWizardCompleted": True}).encode("utf-8"))
        if kind == "http":
            raise _http_error(request.full_url, int(action[1]))
        raise RuntimeError(f"Unknown action: {action}")

    jf_auth = request.get_header("Authorization") or ""
    if path == "/Users/AuthenticateByName" and method == "POST":
        if server_type != "emby" and not (jf_auth.startswith("MediaBrowser ") and 'Client="' in jf_auth):
            raise _http_error(request.full_url, 400, b"Value cannot be null. (Parameter 'request.App')")
        if state.get("completed_posted") and server_type == "emby":
            idx = state.get("post_complete_polls", 0)
            state["post_complete_polls"] = idx + 1
            state_path.write_text(json.dumps(state), encoding="utf-8")
            script = state.get("post_complete_script") or []
            if script:
                action = script[idx] if idx < len(script) else script[-1]
                kind = action[0]
                if kind == "connrefused":
                    raise urllib.error.URLError(ConnectionRefusedError(111, "Connection refused"))
                if kind == "http":
                    raise _http_error(request.full_url, int(action[1]))
                if kind == "auth_ok":
                    pass
                else:
                    raise RuntimeError(f"Unknown auth action: {action}")
        creds = state.get("credentials") or {}
        if isinstance(body, dict) and creds.get(body.get("Username")) == body.get("Pw"):
            return io.BytesIO(json.dumps({
                "AccessToken": "test-token",
                "User": {"Id": "user-1"},
                "ServerId": "0123456789abcdef",
            }).encode("utf-8"))
        raise _http_error(request.full_url, 401, b"Invalid username or password entered.")

    if path == "/Sessions/Logout" and method == "POST":
        token_ok = 'Token="test-token"' in jf_auth if server_type != "emby" else request.get_header("X-emby-token") == "test-token"
        if token_ok:
            state["logouts"] = state.get("logouts", 0) + 1
            state_path.write_text(json.dumps(state), encoding="utf-8")
            return io.BytesIO(b"")
        raise _http_error(request.full_url, 401, b"Unauthorized")

    raise _http_error(request.full_url, 404, b"Not Found")


sys.argv = args
noop_sleep = os.environ.get("MOCK_NOOP_SLEEP") == "1"
if noop_sleep:
    with patch("urllib.request.urlopen", side_effect=open_request), patch("time.sleep"):
        exec(compile(sys.stdin.read(), "<seed-jellyfin-test>", "exec"), {"__name__": "__main__"})
else:
    with patch("urllib.request.urlopen", side_effect=open_request):
        exec(compile(sys.stdin.read(), "<seed-jellyfin-test>", "exec"), {"__name__": "__main__"})
'''


class _ReusableThreadingHTTPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


class _PhasedMediaServer:
    """Placeholder (pub=false, /Startup/* 503 text/html) -> port closed gap -> real server."""

    def __init__(self, placeholder_startup_hits, gap, real_completed, real_startup_status=401):
        self.hits_left = placeholder_startup_hits
        self.gap = gap
        self.real_completed = real_completed
        self.real_startup_status = real_startup_status
        self.phase = "placeholder"
        self.requests = []
        self.lock = threading.Lock()
        sock = socket.socket()
        sock.bind(("127.0.0.1", 0))
        self.port = sock.getsockname()[1]
        sock.close()
        self._srv = None
        self._thread = None
        self._closed = False
        self._start()

    def _handler(outer):
        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format, *args):  # noqa: A002
                pass

            def _send(self, code, body, ctype="application/json"):
                self.send_response(code)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(body)

            def _do(self, method):
                length = int(self.headers.get("Content-Length") or "0")
                if length:
                    self.rfile.read(length)
                with outer.lock:
                    outer.requests.append((outer.phase, method, self.path))
                    phase = outer.phase
                if phase == "placeholder":
                    if self.path == "/System/Info/Public":
                        self._send(200, json.dumps(jellyfin_public_info(False)).encode("utf-8"))
                        return
                    self._send(503, b"<html>starting</html>", "text/html")
                    if self.path.startswith("/Startup/"):
                        with outer.lock:
                            outer.hits_left -= 1
                            if outer.hits_left == 0:
                                threading.Thread(target=outer._switch, daemon=True).start()
                    return
                if self.path == "/System/Info/Public":
                    self._send(200, json.dumps(jellyfin_public_info(outer.real_completed)).encode("utf-8"))
                    return
                if self.path.startswith("/Startup/"):
                    if outer.real_completed:
                        self._send(outer.real_startup_status, b'{"error":"Unauthorized"}')
                    else:
                        self._send(200, b'{"UICulture":"en-US"}')
                    return
                self._send(404, b"{}")

            def do_GET(self):
                self._do("GET")

            def do_POST(self):
                self._do("POST")

        return Handler

    def _start(self):
        self._srv = _ReusableThreadingHTTPServer(("127.0.0.1", self.port), self._handler())
        self._thread = threading.Thread(target=self._srv.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True)
        self._thread.start()

    def _switch(self):
        time.sleep(0.05)
        if self._srv is not None:
            self._srv.shutdown()
            self._srv.server_close()
        with self.lock:
            self.phase = "gap"
        time.sleep(self.gap)
        with self.lock:
            if self._closed:
                return
            self.phase = "real"
        self._start()

    def close(self):
        with self.lock:
            self._closed = True
        if self._srv is not None:
            try:
                self._srv.shutdown()
                self._srv.server_close()
            except Exception:
                pass
            self._srv = None
        if self._thread is not None:
            self._thread.join(timeout=5.0)
            self._thread = None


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

    def _install_fake_python(self, initial_state):
        fake_bin = self.root / "fake-bin"
        fake_bin.mkdir(parents=True, exist_ok=True)
        os.chmod(fake_bin, 0o755)
        fake_py = fake_bin / "python3"
        fake_py.write_text(FAKE_PYTHON_HTTP, encoding="utf-8")
        os.chmod(fake_py, 0o755)
        (self.root / "http-requests.jsonl").unlink(missing_ok=True)
        (self.root / "mock-http-state.json").write_text(json.dumps(initial_state), encoding="utf-8")
        return fake_bin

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

    def test_emby_signin_retries_401_and_503_then_succeeds(self):
        server = _MockMediaServer(
            server_type="emby",
            initial_completed=False,
            post_complete_auth_script=[
                ("json", 401, {"error": "not ready"}),
                ("raw", 503, b"Service Unavailable"),
                ("raw", 502, b"Bad Gateway"),
                ("raw", 200, b'{"AccessToken":'),
                ("auth_check",),
            ],
        )
        port = server.start()
        self.addCleanup(server.close)

        result = self._run_seed(
            port,
            server_kind="emby",
            env_overrides={
                "AF_SEED_COMPLETE_TIMEOUT": "5",
                "AF_SEED_COMPLETE_INTERVAL": "0.02",
            },
        )
        log_text = self._log_text()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + log_text)
        self.assertEqual(server.post_complete_auth_polls, 5)
        self.assertEqual(server.logouts, 1)
        combined = result.stdout + result.stderr + log_text
        self.assertNotIn("master-test-password", combined)
        self.assertNotIn("test-token", combined)

    def test_emby_signin_401_until_deadline_fails_with_exact_message_and_bounded_attempts(self):
        server = _MockMediaServer(
            server_type="emby",
            initial_completed=False,
            post_complete_auth_script=[
                ("json", 401, {"error": "Invalid username or password entered."}),
            ],
        )
        port = server.start()
        self.addCleanup(server.close)

        started = time.monotonic()
        result = self._run_seed(
            port,
            server_kind="emby",
            env_overrides={
                "AF_SEED_COMPLETE_TIMEOUT": "0.25",
                "AF_SEED_COMPLETE_INTERVAL": "0.05",
            },
        )
        elapsed = time.monotonic() - started
        log_text = self._log_text()

        self.assertEqual(result.returncode, 1)
        self.assertIn("Server did not confirm completion of initial setup", log_text)
        self.assertIn("Jellyfin/Emby did not become reachable or initial user setup failed.", result.stderr)
        self.assertGreaterEqual(server.post_complete_auth_polls, 2)
        self.assertLessEqual(server.post_complete_auth_polls, 6)
        self.assertLess(elapsed, 5.0)
        self.assertNotIn("master-test-password", result.stdout + result.stderr + log_text)

    def test_emby_connection_refused_during_restart_then_signin_succeeds(self):
        fake_bin = self._install_fake_python({
            "server_type": "emby",
            "completed": False,
            "completed_posted": False,
            "post_complete_polls": 0,
            "post_complete_script": [["connrefused"], ["connrefused"], ["connrefused"], ["auth_ok"]],
        })

        result = self._run_seed(
            8097,
            server_kind="emby",
            extra_path=str(fake_bin),
            env_overrides={
                "AF_SEED_COMPLETE_TIMEOUT": "5",
                "AF_SEED_COMPLETE_INTERVAL": "0.02",
            },
        )
        log_text = self._log_text()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + log_text)
        state = json.loads((self.root / "mock-http-state.json").read_text(encoding="utf-8"))
        self.assertEqual(state["post_complete_polls"], 4)
        self.assertEqual(state.get("logouts"), 1)
        self.assertNotIn("master-test-password", result.stdout + result.stderr + log_text)
        self.assertNotIn("test-token", result.stdout + result.stderr + log_text)

    def test_emby_already_completed_skips_startup_wizard_and_honors_rotation_contract(self):
        cases = [
            (
                "update_keeps_existing_even_if_operator_changed_password",
                {"master-test-user": "operator-changed-password"},
                {"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": ""},
                False,
                "operator-changed-password",
            ),
            (
                "keep_existing_secrets_blocks_rotation",
                {"master-test-user": "master-test-password"},
                {"AF_KEEP_EXISTING_SECRETS": "1", "AF_CONFIG_PASS": "rotated-test-password"},
                False,
                "master-test-password",
            ),
            (
                "explicit_config_pass_rotates_password",
                {"master-test-user": "master-test-password"},
                {"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": "rotated-test-password"},
                True,
                "rotated-test-password",
            ),
            (
                "force_rotation_rotates_password",
                {"master-test-user": "master-test-password"},
                {"AF_KEEP_EXISTING_SECRETS": "0", "AF_FORCE_PASSWORD_ROTATION": "1", "AF_PASS": "rotated-test-password"},
                True,
                "rotated-test-password",
            ),
        ]
        for label, init_creds, overrides, expect_rotate, expected_pw in cases:
            with self.subTest(label=label):
                self.logfile.unlink(missing_ok=True)
                server = _MockMediaServer(
                    server_type="emby",
                    initial_completed=True,
                    initial_credentials=init_creds,
                )
                port = server.start()
                try:
                    result = self._run_seed(port, server_kind="emby", env_overrides=overrides)
                    log_text = self._log_text()
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr + log_text)
                    method_paths = [(r["method"], r["path"]) for r in server.requests]
                    self.assertNotIn(("POST", "/Startup/Configuration"), method_paths)
                    self.assertNotIn(("GET", "/Startup/User"), method_paths)
                    self.assertNotIn(("POST", "/Startup/User"), method_paths)
                    self.assertNotIn(("POST", "/Startup/Complete"), method_paths)
                    self.assertEqual(server.credentials.get("master-test-user"), expected_pw)
                    if expect_rotate:
                        self.assertIn(("POST", "/Users/AuthenticateByName"), method_paths)
                        self.assertIn(("POST", "/Users/user-1/Password"), method_paths)
                        self.assertEqual(server.logouts, 1)
                    else:
                        self.assertEqual(
                            method_paths,
                            [("GET", "/System/Info/Public"), ("GET", "/Startup/Configuration")],
                        )
                    combined = result.stdout + result.stderr + log_text
                    for secret in ("master-test-password", "rotated-test-password", "operator-changed-password", "test-token"):
                        self.assertNotIn(secret, combined)
                finally:
                    server.close()

    # ── Round-4 fixes: NIT-2 (port-closed gap), NIT-4 (total timeout), NIT-5 (Jellyfin sign-in) ──

    def test_unsupported_server_kind_fails_closed(self):
        server = _MockMediaServer(server_type="emby", initial_completed=False)
        port = server.start()
        self.addCleanup(server.close)

        result = self._run_seed(port, server_kind="plex")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Unsupported media server kind", self._log_text())

    # ── Jellyfin-shaped tests (StartupWizardCompleted in /System/Info/Public) ──

    def test_jellyfin_wizard_reports_false_twice_then_true_succeeds(self):
        server = _MockMediaServer(
            server_type="jellyfin",
            initial_completed=False,
            post_complete_script=[
                ("json", 200, jellyfin_public_info(False)),
                ("json", 200, jellyfin_public_info(False)),
                ("json", 200, jellyfin_public_info(True)),
            ],
        )
        port = server.start()
        self.addCleanup(server.close)

        result = self._run_seed(
            port,
            server_kind="jellyfin",
            env_overrides={
                "AF_SEED_COMPLETE_TIMEOUT": "5",
                "AF_SEED_COMPLETE_INTERVAL": "0.02",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + self._log_text())
        self.assertEqual(server.post_complete_polls, 3)
        paths = [(r["method"], r["path"]) for r in server.requests]
        self.assertIn(("POST", "/Startup/Complete"), paths)
        self.assertNotIn("master-test-password", result.stdout + result.stderr + self._log_text())

    def test_jellyfin_transient_5xx_and_truncated_json_during_restart_then_true_succeeds(self):
        server = _MockMediaServer(
            server_type="jellyfin",
            initial_completed=False,
            post_complete_script=[
                ("raw", 503, b"Service Unavailable"),
                ("raw", 502, b"Bad Gateway"),
                ("raw", 500, b"Internal Server Error"),
                ("raw", 200, b'{"StartupWizard'),
                ("json", 200, jellyfin_public_info(True)),
            ],
        )
        port = server.start()
        self.addCleanup(server.close)

        result = self._run_seed(
            port,
            server_kind="jellyfin",
            env_overrides={
                "AF_SEED_COMPLETE_TIMEOUT": "5",
                "AF_SEED_COMPLETE_INTERVAL": "0.02",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + self._log_text())
        self.assertEqual(server.post_complete_polls, 5)

    def test_jellyfin_restart_false_and_connection_refused_then_true_succeeds(self):
        # Fails on pre-fix 63565ad1 (which aborts immediately on the first `false`, and only
        # retried URLError up to 20 times in call()).
        fake_bin = self._install_fake_python({
            "server_type": "jellyfin",
            "completed": False,
            "completed_posted": False,
            "post_complete_polls": 0,
            "post_complete_script": [["false"], ["connrefused"], ["connrefused"], ["http", 503], ["true"]],
        })

        result = self._run_seed(
            8096,
            server_kind="jellyfin",
            extra_path=str(fake_bin),
            env_overrides={
                "AF_SEED_COMPLETE_TIMEOUT": "5",
                "AF_SEED_COMPLETE_INTERVAL": "0.02",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + self._log_text())
        state = json.loads((self.root / "mock-http-state.json").read_text(encoding="utf-8"))
        self.assertEqual(state["post_complete_polls"], 5)
        self.assertNotIn("master-test-password", result.stdout + result.stderr + self._log_text())

    def test_jellyfin_never_becomes_true_fails_after_shrunk_deadline_with_exact_message_and_bounded_attempts(self):
        server = _MockMediaServer(
            server_type="jellyfin",
            initial_completed=False,
            post_complete_script=[
                ("json", 200, jellyfin_public_info(False)),
            ],
        )
        port = server.start()
        self.addCleanup(server.close)

        started = time.monotonic()
        result = self._run_seed(
            port,
            server_kind="jellyfin",
            env_overrides={
                "AF_SEED_COMPLETE_TIMEOUT": "0.25",
                "AF_SEED_COMPLETE_INTERVAL": "0.05",
            },
        )
        elapsed = time.monotonic() - started
        log_text = self._log_text()

        self.assertEqual(result.returncode, 1)
        self.assertIn("Server did not confirm completion of initial setup", log_text)
        self.assertIn("Jellyfin/Emby did not become reachable or initial user setup failed.", result.stderr)
        self.assertGreaterEqual(server.post_complete_polls, 2)
        self.assertLessEqual(server.post_complete_polls, 6)
        self.assertLess(elapsed, 5.0)
        self.assertNotIn("master-test-password", result.stdout + result.stderr + log_text)

    def test_jellyfin_persistent_connection_refused_after_complete_fails_with_exact_message_and_bounded_attempts(self):
        fake_bin = self._install_fake_python({
            "server_type": "jellyfin",
            "completed": False,
            "completed_posted": False,
            "post_complete_polls": 0,
            "post_complete_script": [["connrefused"]],
        })

        started = time.monotonic()
        result = self._run_seed(
            8096,
            server_kind="jellyfin",
            extra_path=str(fake_bin),
            env_overrides={
                "AF_SEED_COMPLETE_TIMEOUT": "0.2",
                "AF_SEED_COMPLETE_INTERVAL": "0.05",
            },
        )
        elapsed = time.monotonic() - started
        log_text = self._log_text()
        state = json.loads((self.root / "mock-http-state.json").read_text(encoding="utf-8"))

        self.assertEqual(result.returncode, 1)
        self.assertIn("Server did not confirm completion of initial setup", log_text)
        self.assertGreaterEqual(state["post_complete_polls"], 2)
        self.assertLessEqual(state["post_complete_polls"], 5)
        self.assertLess(elapsed, 5.0)

    def test_jellyfin_hanging_request_respects_per_request_timeout_and_deadline(self):
        hang_event = threading.Event()
        server = _MockMediaServer(
            server_type="jellyfin",
            initial_completed=False,
            post_complete_script=[("hang",)],
            hang_event=hang_event,
        )
        port = server.start()
        self.addCleanup(server.close)

        started = time.monotonic()
        result = self._run_seed(
            port,
            server_kind="jellyfin",
            env_overrides={
                "AF_SEED_COMPLETE_TIMEOUT": "0.3",
                "AF_SEED_COMPLETE_INTERVAL": "0.05",
                "AF_SEED_COMPLETE_REQUEST_TIMEOUT": "0.15",
            },
        )
        elapsed = time.monotonic() - started
        log_text = self._log_text()

        self.assertEqual(result.returncode, 1)
        self.assertIn("Server did not confirm completion of initial setup", log_text)
        self.assertGreaterEqual(server.post_complete_polls, 1)
        self.assertLessEqual(server.post_complete_polls, 4)
        self.assertLess(elapsed, 3.0)

    def test_jellyfin_immediate_true_succeeds_in_single_post_complete_check(self):
        server = _MockMediaServer(
            server_type="jellyfin",
            initial_completed=False,
            post_complete_script=[
                ("json", 200, jellyfin_public_info(True)),
            ],
        )
        port = server.start()
        self.addCleanup(server.close)

        result = self._run_seed(port, server_kind="jellyfin")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + self._log_text())
        self.assertEqual(server.post_complete_polls, 1)

    def test_jellyfin_existing_completed_install_skips_wizard_and_honors_rotation_contract(self):
        cases = [
            ("keep_default", {"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": ""}, False),
            ("keep_blocks_rotation", {"AF_KEEP_EXISTING_SECRETS": "1", "AF_CONFIG_PASS": "rotated-test-password"}, False),
            ("explicit_rotation", {"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": "rotated-test-password"}, True),
        ]
        for label, overrides, expect_rotate in cases:
            with self.subTest(label=label):
                self.logfile.unlink(missing_ok=True)
                server = _MockMediaServer(
                    server_type="jellyfin",
                    initial_completed=True,
                    initial_credentials={"master-test-user": "master-test-password"},
                )
                port = server.start()
                try:
                    result = self._run_seed(port, server_kind="jellyfin", env_overrides=overrides)
                    log_text = self._log_text()
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr + log_text)
                    paths = [r["path"] for r in server.requests]
                    self.assertNotIn("/Startup/Complete", paths)
                    if expect_rotate:
                        self.assertIn("/Users/AuthenticateByName", paths)
                        self.assertIn("/Users/user-1/Password", paths)
                        self.assertEqual(server.logouts, 1)
                    else:
                        self.assertEqual(paths, ["/System/Info/Public"])
                    combined = result.stdout + result.stderr + log_text
                    self.assertNotIn("master-test-password", combined)
                    self.assertNotIn("rotated-test-password", combined)
                    self.assertNotIn("test-token", combined)
                finally:
                    server.close()

    def test_non_5xx_client_error_fails_fast_without_waiting_deadline(self):
        for server_type in ("jellyfin", "emby"):
            with self.subTest(server_type=server_type):
                self.logfile.unlink(missing_ok=True)
                server = _MockMediaServer(
                    server_type=server_type,
                    initial_completed=False,
                    post_complete_script=[("json", 404, {"error": "not found"})] if server_type == "jellyfin" else None,
                    post_complete_auth_script=[("json", 404, {"error": "not found"})] if server_type == "emby" else None,
                )
                port = server.start()
                try:
                    started = time.monotonic()
                    result = self._run_seed(
                        port,
                        server_kind=server_type,
                        env_overrides={
                            "AF_SEED_COMPLETE_TIMEOUT": "10",
                            "AF_SEED_COMPLETE_INTERVAL": "1",
                        },
                    )
                    elapsed = time.monotonic() - started
                    self.assertEqual(result.returncode, 1)
                    polls = server.post_complete_auth_polls if server_type == "emby" else server.post_complete_polls
                    self.assertEqual(polls, 1)
                    self.assertLess(elapsed, 5.0)
                finally:
                    server.close()

    def test_attempt_cap_bounds_polling_when_sleep_is_noop(self):
        # Exercises max_attempts directly with default 90s / 1s settings (cap == 91) and
        # time.sleep patched to a no-op, so removing the attempt cap would spin for 90s.
        cases = [
            ("jellyfin_never_true", "jellyfin", [["false"]], 8096),
            ("emby_always_503", "emby", [["http", 503]], 8097),
        ]
        for label, server_type, script, port in cases:
            with self.subTest(label=label):
                self.logfile.unlink(missing_ok=True)
                fake_bin = self._install_fake_python({
                    "server_type": server_type,
                    "completed": False,
                    "completed_posted": False,
                    "post_complete_polls": 0,
                    "post_complete_script": script,
                })
                started = time.monotonic()
                result = self._run_seed(
                    port,
                    server_kind=server_type,
                    extra_path=str(fake_bin),
                    env_overrides={"MOCK_NOOP_SLEEP": "1"},
                )
                elapsed = time.monotonic() - started
                log_text = self._log_text()
                state = json.loads((self.root / "mock-http-state.json").read_text(encoding="utf-8"))

                self.assertEqual(result.returncode, 1)
                self.assertIn("Server did not confirm completion of initial setup", log_text)
                self.assertEqual(state["post_complete_polls"], 91)
                self.assertLess(elapsed, 5.0)

    # ── Round-3 fixes: MAJ-1, MIN-2, MIN-3, NIT-4, NIT-5 ──────────────────────

    def test_jellyfin_placeholder_then_completed_server_exits_without_replaying_startup(self):
        # Reproduces live drill 20261221-125642-jellyfin-12515: Jellyfin's SetupServer placeholder
        # returns StartupWizardCompleted=false on /System/Info/Public and 503 text/html on
        # /Startup/* before the real server comes up and returns 401 on /Startup/*.
        cases = [
            ("update_keep_existing", {"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": ""}, False, "operator-changed-password"),
            ("update_explicit_rotation", {"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": "rotated-test-password"}, True, "rotated-test-password"),
        ]
        for label, overrides, expect_rotate, expected_pw in cases:
            with self.subTest(label=label):
                self.logfile.unlink(missing_ok=True)
                init_pw = "master-test-password" if expect_rotate else "operator-changed-password"
                server = _MockMediaServer(
                    server_type="jellyfin",
                    initial_completed=True,
                    initial_credentials={"master-test-user": init_pw},
                    placeholder_polls=3,
                )
                port = server.start()
                try:
                    result = self._run_seed(
                        port,
                        server_kind="jellyfin",
                        env_overrides={
                            **overrides,
                            "AF_SEED_READY_TIMEOUT": "5",
                            "AF_SEED_COMPLETE_INTERVAL": "0.02",
                        },
                    )
                    log_text = self._log_text()
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr + log_text)
                    self.assertEqual(server.placeholder_polls, 0)
                    method_paths = [(r["method"], r["path"]) for r in server.requests]
                    self.assertNotIn(("GET", "/Startup/User"), method_paths)
                    self.assertNotIn(("POST", "/Startup/User"), method_paths)
                    self.assertNotIn(("POST", "/Startup/Configuration"), method_paths)
                    self.assertNotIn(("POST", "/Startup/Complete"), method_paths)
                    self.assertEqual(server.credentials.get("master-test-user"), expected_pw)
                    if expect_rotate:
                        self.assertIn(("POST", "/Users/AuthenticateByName"), method_paths)
                        self.assertIn(("POST", "/Users/user-1/Password"), method_paths)
                        self.assertEqual(server.logouts, 1)
                    else:
                        self.assertNotIn(("POST", "/Users/AuthenticateByName"), method_paths)
                finally:
                    server.close()

    def test_jellyfin_placeholder_then_fresh_server_seeds_successfully(self):
        server = _MockMediaServer(
            server_type="jellyfin",
            initial_completed=False,
            placeholder_polls=2,
            post_complete_script=[("json", 200, jellyfin_public_info(True))],
        )
        port = server.start()
        self.addCleanup(server.close)

        result = self._run_seed(
            port,
            server_kind="jellyfin",
            env_overrides={
                "AF_SEED_READY_TIMEOUT": "5",
                "AF_SEED_COMPLETE_INTERVAL": "0.02",
                "AF_SEED_FRESH_DATA": "1",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + self._log_text())
        self.assertEqual(server.placeholder_polls, 0)
        self.assertEqual(server.credentials.get("master-test-user"), "master-test-password")
        paths = [(r["method"], r["path"]) for r in server.requests]
        self.assertIn(("POST", "/Startup/Complete"), paths)

    def test_probe_startup_gate_fails_closed_on_non_auth_http_errors(self):
        # Kills mutation R2 (treating any HTTPError on /Startup/Configuration as completed)
        # and also exercises 403 -> completed (R3).
        for server_type in ("emby", "jellyfin"):
            for status_code in (500, 404, 400):
                with self.subTest(server_type=server_type, status_code=status_code):
                    self.logfile.unlink(missing_ok=True)
                    server = _MockMediaServer(
                        server_type=server_type,
                        initial_completed=False,
                        probe_status_override=status_code,
                    )
                    port = server.start()
                    try:
                        result = self._run_seed(
                            port,
                            server_kind=server_type,
                            env_overrides={"AF_SEED_READY_TIMEOUT": "2", "AF_SEED_COMPLETE_INTERVAL": "0.02"},
                        )
                        self.assertEqual(result.returncode, 1)
                        posts = [r for r in server.requests if r["method"] == "POST" and r["path"].startswith("/Startup/")]
                        self.assertEqual(posts, [])
                    finally:
                        server.close()

            with self.subTest(server_type=server_type, status_code=403):
                self.logfile.unlink(missing_ok=True)
                server = _MockMediaServer(
                    server_type=server_type,
                    initial_completed=False,
                    probe_status_override=403,
                )
                port = server.start()
                try:
                    result = self._run_seed(
                        port,
                        server_kind=server_type,
                        env_overrides={"AF_SEED_READY_TIMEOUT": "2", "AF_SEED_COMPLETE_INTERVAL": "0.02"},
                    )
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr + self._log_text())
                    posts = [r for r in server.requests if r["method"] == "POST" and r["path"].startswith("/Startup/")]
                    self.assertEqual(posts, [])
                finally:
                    server.close()

    def test_emby_signin_ignores_200_without_access_token_and_keeps_polling(self):
        # Kills mutation R6 (accepting HTTP 200 from /Users/AuthenticateByName without a non-empty AccessToken).
        with self.subTest(case="recovers_when_token_appears"):
            self.logfile.unlink(missing_ok=True)
            server = _MockMediaServer(
                server_type="emby",
                initial_completed=False,
                post_complete_auth_script=[
                    ("json", 200, {"User": {"Id": "user-1"}}),
                    ("json", 200, {"User": {"Id": "user-1"}, "AccessToken": "   "}),
                    ("auth_check",),
                ],
            )
            port = server.start()
            try:
                result = self._run_seed(
                    port,
                    server_kind="emby",
                    env_overrides={"AF_SEED_COMPLETE_TIMEOUT": "5", "AF_SEED_COMPLETE_INTERVAL": "0.02"},
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr + self._log_text())
                self.assertEqual(server.post_complete_auth_polls, 3)
                self.assertEqual(server.logouts, 1)
            finally:
                server.close()

        with self.subTest(case="fails_closed_when_token_stays_missing"):
            self.logfile.unlink(missing_ok=True)
            server = _MockMediaServer(
                server_type="emby",
                initial_completed=False,
                post_complete_auth_script=[
                    ("json", 200, {"User": {"Id": "user-1"}}),
                ],
            )
            port = server.start()
            try:
                result = self._run_seed(
                    port,
                    server_kind="emby",
                    env_overrides={"AF_SEED_COMPLETE_TIMEOUT": "0.2", "AF_SEED_COMPLETE_INTERVAL": "0.05"},
                )
                self.assertEqual(result.returncode, 1)
                self.assertIn("Server did not confirm completion of initial setup", self._log_text())
                self.assertGreaterEqual(server.post_complete_auth_polls, 2)
                self.assertEqual(server.logouts, 0)
            finally:
                server.close()

    def test_emby_fresh_install_confirms_with_explicit_af_config_pass_not_master_pass(self):
        # Kills mutation R15 (confirming Emby sign-in with MASTER_PASS instead of seeded AF_CONFIG_PASS).
        server = _MockMediaServer(server_type="emby", initial_completed=False)
        port = server.start()
        self.addCleanup(server.close)

        result = self._run_seed(
            port,
            server_kind="emby",
            env_overrides={
                "AF_CONFIG_PASS": "explicit-config-password",
                "AF_SEED_COMPLETE_TIMEOUT": "5",
                "AF_SEED_COMPLETE_INTERVAL": "0.02",
                "AF_SEED_FRESH_DATA": "1",
            },
        )
        log_text = self._log_text()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + log_text)
        self.assertEqual(server.credentials.get("master-test-user"), "explicit-config-password")
        self.assertEqual(server.post_complete_auth_polls, 1)
        self.assertEqual(server.logouts, 1)
        auth_reqs = [r for r in server.requests if r["path"] == "/Users/AuthenticateByName"]
        self.assertEqual(len(auth_reqs), 1)
        self.assertEqual(auth_reqs[0]["body"], {"Username": "master-test-user", "Pw": "explicit-config-password"})
        combined = result.stdout + result.stderr + log_text
        for secret in ("master-test-password", "explicit-config-password", "test-token"):
            self.assertNotIn(secret, combined)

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

    def test_installers_wire_fresh_data_flag_to_seed_jellyfin_master_user(self):
        emby_src = (ROOT / "packages/package/install/installpackage-emby").read_text(encoding="utf-8")
        jf_src = (ROOT / "packages/package/install/installpackage-jellyfin").read_text(encoding="utf-8")
        self.assertIn('AF_SEED_FRESH_DATA="$EMBY_FRESH_DATA" seed_jellyfin_master_user "${APP_PORT}" "emby"', emby_src)
        self.assertIn('AF_SEED_FRESH_DATA="$JELLYFIN_FRESH_DATA" seed_jellyfin_master_user "${APP_PORT}" "jellyfin"', jf_src)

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

    def test_rotation_with_changed_password_fails_with_clear_message_and_no_traceback(self):
        # NIT-5: failing password rotation reports a clear actionable message, no raw traceback,
        # no leaked passwords, and leaves the server's password untouched.
        for server_type in ("emby", "jellyfin"):
            with self.subTest(server_type=server_type):
                self.logfile.unlink(missing_ok=True)
                server = _MockMediaServer(
                    server_type=server_type,
                    initial_completed=True,
                    initial_credentials={"master-test-user": "operator-changed-password"},
                )
                port = server.start()
                try:
                    result = self._run_seed(
                        port,
                        server_kind=server_type,
                        env_overrides={
                            "AF_KEEP_EXISTING_SECRETS": "0",
                            "AF_CONFIG_PASS": "rotated-test-password",
                        },
                    )
                    log_text = self._log_text()
                    self.assertEqual(result.returncode, 1)
                    self.assertIn(
                        "Existing admin password differs from MASTER_PASS; set AF_KEEP_EXISTING_SECRETS=1 or rotate it in the Emby/Jellyfin UI",
                        log_text,
                    )
                    self.assertNotIn("Traceback", log_text)
                    self.assertNotIn("Traceback", result.stderr)
                    self.assertEqual(server.credentials.get("master-test-user"), "operator-changed-password")
                    startup_posts = [r for r in server.requests if r["method"] == "POST" and r["path"].startswith("/Startup/")]
                    self.assertEqual(startup_posts, [])
                    combined = result.stdout + result.stderr + log_text
                    for secret in ("master-test-password", "rotated-test-password", "operator-changed-password", "test-token"):
                        self.assertNotIn(secret, combined)
                finally:
                    server.close()

    # ── Round-4 fixes: NIT-2 (port-closed gap), NIT-4 (total timeout), NIT-5 (Jellyfin sign-in) ──

    def test_jellyfin_placeholder_port_closed_gap_then_completed_real_server(self):
        # NIT-2 (audit scenario s2): port closes between SetupServer shutdown and real Kestrel bind.
        # Kills mutation M2 (probe_startup_gate re-raising transport errors immediately).
        phased = _PhasedMediaServer(placeholder_startup_hits=2, gap=0.6, real_completed=True)
        self.addCleanup(phased.close)

        result = self._run_seed(
            phased.port,
            server_kind="jellyfin",
            env_overrides={"AF_SEED_READY_TIMEOUT": "10", "AF_SEED_COMPLETE_INTERVAL": "0.1"},
        )
        posts = [r for r in phased.requests if r[1] == "POST"]
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr + self._log_text())
        self.assertEqual(posts, [])
        self.assertIn(("real", "GET", "/Startup/Configuration"), phased.requests)

    def test_jellyfin_persistent_placeholder_fails_closed_at_ready_timeout(self):
        server = _MockMediaServer(
            server_type="jellyfin",
            initial_completed=True,
            initial_credentials={"master-test-user": "operator-changed-password"},
            placeholder_polls=10**6,
        )
        port = server.start()
        self.addCleanup(server.close)

        started = time.monotonic()
        result = self._run_seed(
            port,
            server_kind="jellyfin",
            env_overrides={"AF_SEED_READY_TIMEOUT": "0.5", "AF_SEED_COMPLETE_INTERVAL": "0.05"},
        )
        elapsed = time.monotonic() - started
        self.assertEqual(result.returncode, 1)
        self.assertEqual([r for r in server.requests if r["method"] == "POST"], [])
        self.assertEqual(server.credentials.get("master-test-user"), "operator-changed-password")
        self.assertLess(elapsed, 4.0)

    def test_overall_seed_total_timeout_caps_all_phases(self):
        # NIT-4: AF_SEED_TOTAL_TIMEOUT caps readiness, probe, and confirmation phases even when
        # individual phase timeouts are much larger.
        with self.subTest(phase="probe_phase_capped"):
            self.logfile.unlink(missing_ok=True)
            server = _MockMediaServer(
                server_type="jellyfin",
                initial_completed=True,
                placeholder_polls=10**6,
            )
            port = server.start()
            try:
                started = time.monotonic()
                result = self._run_seed(
                    port,
                    server_kind="jellyfin",
                    env_overrides={
                        "AF_SEED_TOTAL_TIMEOUT": "0.4",
                        "AF_SEED_READY_TIMEOUT": "300",
                        "AF_SEED_COMPLETE_TIMEOUT": "90",
                        "AF_SEED_COMPLETE_INTERVAL": "0.05",
                    },
                )
                elapsed = time.monotonic() - started
                self.assertEqual(result.returncode, 1)
                self.assertLess(elapsed, 3.0)
            finally:
                server.close()

        with self.subTest(phase="initial_readiness_hang_capped"):
            self.logfile.unlink(missing_ok=True)
            hang_event = threading.Event()
            server = _MockMediaServer(
                server_type="jellyfin",
                initial_completed=False,
                hang_initial_public=True,
                hang_event=hang_event,
            )
            port = server.start()
            try:
                started = time.monotonic()
                result = self._run_seed(
                    port,
                    server_kind="jellyfin",
                    env_overrides={"AF_SEED_TOTAL_TIMEOUT": "0.4"},
                )
                elapsed = time.monotonic() - started
                self.assertEqual(result.returncode, 1)
                self.assertIn("Timed out waiting for", self._log_text())
                self.assertLess(elapsed, 3.0)
            finally:
                server.close()

        with self.subTest(phase="post_complete_confirmation_capped"):
            self.logfile.unlink(missing_ok=True)
            server = _MockMediaServer(
                server_type="jellyfin",
                initial_completed=False,
                post_complete_script=[("json", 200, jellyfin_public_info(False))],
            )
            port = server.start()
            try:
                started = time.monotonic()
                result = self._run_seed(
                    port,
                    server_kind="jellyfin",
                    env_overrides={
                        "AF_SEED_TOTAL_TIMEOUT": "0.4",
                        "AF_SEED_COMPLETE_TIMEOUT": "90",
                        "AF_SEED_COMPLETE_INTERVAL": "0.05",
                    },
                )
                elapsed = time.monotonic() - started
                self.assertEqual(result.returncode, 1)
                self.assertIn("Server did not confirm completion of initial setup", self._log_text())
                self.assertLess(elapsed, 3.0)
            finally:
                server.close()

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

    def test_jellyfin_fresh_install_peer_overwrote_password_fails_closed(self):
        # NIT-5: if a LAN peer overwrote /Startup/User before /Startup/Complete so /System/Info/Public
        # reports StartupWizardCompleted=true but our seeded password is rejected, fail closed after 3x 401.
        server = _MockMediaServer(
            server_type="jellyfin",
            initial_completed=False,
            post_complete_script=[("json", 200, jellyfin_public_info(True))],
            post_complete_auth_script=[("json", 401, {"error": "Invalid username or password"})],
        )
        port = server.start()
        self.addCleanup(server.close)

        started = time.monotonic()
        result = self._run_seed(
            port,
            server_kind="jellyfin",
            env_overrides={
                "AF_SEED_FRESH_DATA": "1",
                "AF_SEED_COMPLETE_TIMEOUT": "30",
                "AF_SEED_COMPLETE_INTERVAL": "0.02",
            },
        )
        elapsed = time.monotonic() - started
        log_text = self._log_text()
        self.assertEqual(result.returncode, 1)
        self.assertIn("Server did not confirm completion of initial setup: seeded admin sign-in failed", log_text)
        self.assertEqual(server.post_complete_auth_polls, 3)
        self.assertEqual(server.logouts, 0)
        self.assertLess(elapsed, 5.0)
        self.assertNotIn("master-test-password", result.stdout + result.stderr + log_text)


    def _start_stalling_startup_server(self, mode):
        """Fresh Jellyfin whose POST /Startup/Configuration answers 503 forever, or hangs."""
        hits = {"post_cfg": 0}
        stop = threading.Event()

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format, *args):  # noqa: A002
                pass

            def _send(self, code, obj=None):
                body = json.dumps(obj).encode("utf-8") if obj is not None else b""
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                if self.path == "/System/Info/Public":
                    return self._send(200, {"StartupWizardCompleted": False, "Version": "12.4", "Id": "x"})
                if self.path == "/Startup/Configuration":
                    return self._send(200, {"UICulture": "en-US"})
                if self.path == "/Startup/User":
                    return self._send(200, {"Name": ""})
                return self._send(404)

            def do_POST(self):
                length = int(self.headers.get("Content-Length") or 0)
                if length:
                    self.rfile.read(length)
                if self.path == "/Startup/Configuration":
                    hits["post_cfg"] += 1
                    if mode == "hang":
                        stop.wait(30)
                        return None
                    return self._send(503)
                return self._send(204)

        srv = _ReusableThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=srv.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True).start()

        def _close():
            stop.set()
            srv.shutdown()
            srv.server_close()

        self.addCleanup(_close)
        return srv.server_address[1], hits

    def test_overall_seed_total_timeout_caps_startup_call_phase(self):
        # call() alone would retry for about 20 x (10 s + 1 s); the overall deadline must cut it short.
        for mode in ("503", "hang"):
            with self.subTest(mode=mode):
                port, hits = self._start_stalling_startup_server(mode)
                started = time.monotonic()
                result = self._run_seed(
                    port,
                    server_kind="jellyfin",
                    env_overrides={"AF_SEED_FRESH_DATA": "1", "AF_SEED_TOTAL_TIMEOUT": "0.6"},
                    timeout=60,
                )
                elapsed = time.monotonic() - started
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertGreaterEqual(hits["post_cfg"], 1)
                self.assertLess(elapsed, 3.0)

if __name__ == "__main__":
    unittest.main()
