"""
AetherFlow v4.0.0 E2E Test Framework
Provides live test case abstractions, assertion helpers, and the HTTP API client.
"""

import http.cookiejar
import json
import os
import re
from typing import Any, Dict, Optional, Tuple
import urllib.error
import urllib.request

# Project root directory
PROJECT_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))


class TestFailure(Exception):
    """Raised when an assertion fails."""


class TestSkip(Exception):
    """Raised when a test is skipped."""


class TestCase:
    """Base class for all live E2E test cases."""

    def __init__(self, test_id: str, feature_id: str, tier: int, description: str):
        self.test_id = test_id
        self.feature_id = feature_id
        self.tier = tier
        self.description = description
        self.passed = False
        self.skipped = False
        self.error_message = ""
        self.duration_ms = 0.0

    def assert_equal(self, actual: Any, expected: Any, msg: str = ""):
        if actual != expected:
            raise TestFailure(
                f"{msg} Expected '{expected}', got '{actual}'"
                if msg
                else f"Expected '{expected}', got '{actual}'"
            )

    def assert_true(self, condition: bool, msg: str = ""):
        if not condition:
            raise TestFailure(msg or "Condition evaluated to False")

    def assert_false(self, condition: bool, msg: str = ""):
        if condition:
            raise TestFailure(msg or "Condition evaluated to True")

    def assert_in(self, item: Any, container: Any, msg: str = ""):
        if item not in container:
            raise TestFailure(
                f"{msg} Item '{item}' not found in container"
                if msg
                else f"Item '{item}' not found in container"
            )

    def assert_not_in(self, item: Any, container: Any, msg: str = ""):
        if item in container:
            raise TestFailure(
                f"{msg} Item '{item}' unexpectedly found in container"
                if msg
                else f"Item '{item}' unexpectedly found in container"
            )

    def assert_regex(self, text: str, pattern: str, msg: str = ""):
        if not re.search(pattern, text):
            raise TestFailure(
                f"{msg} Text does not match pattern '{pattern}'"
                if msg
                else f"Text does not match pattern '{pattern}'"
            )

    def assert_status_code(self, actual_code: int, expected_code: int, msg: str = ""):
        if actual_code != expected_code:
            raise TestFailure(
                f"{msg} Expected HTTP status {expected_code}, got {actual_code}"
                if msg
                else f"Expected HTTP status {expected_code}, got {actual_code}"
            )

    def skip(self, reason: str):
        raise TestSkip(reason)

    def run(self, client: "AetherFlowApiClient", mode: str = "live"):
        raise NotImplementedError("Subclasses must implement run()")


class AetherFlowApiClient:
    """HTTP client for communicating with a live AetherFlow API server."""

    def __init__(self, base_url: str = "http://localhost:8080"):
        self.base_url = base_url.rstrip("/")
        self.cookie_jar = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(
            urllib.request.HTTPCookieProcessor(self.cookie_jar)
        )
        self.jwt_token: Optional[str] = None
        self.csrf_token: Optional[str] = None
        self.auth_username: str = "admin"
        self.auth_password: str = "password"

    def ensure_live_authenticated(self) -> bool:
        """Resolves credentials from E2E env vars, bootstraps admin if needed, and logs in."""
        username = (
            os.environ.get("AETHERFLOW_E2E_USER")
            or os.environ.get("AETHERFLOW_USERNAME")
        )
        password = (
            os.environ.get("AETHERFLOW_E2E_PASS")
            or os.environ.get("AETHERFLOW_PASSWORD")
        )
        self.auth_username = username or "admin"
        self.auth_password = password or "password"

        # Seed initial admin if the database has no users yet (returns 409 if already seeded)
        self.request(
            "POST",
            "/api/v1/public/auth/setup",
            {
                "username": self.auth_username,
                "password": self.auth_password,
            },
        )

        code, resp, _ = self.request(
            "POST",
            "/api/v1/public/auth/login",
            {
                "username": self.auth_username,
                "password": self.auth_password,
            },
            timeout=15,
        )
        if code == 200:
            token = resp.get("token")
            if token:
                self.set_auth_token(token)
            csrf = resp.get("csrf_token")
            if csrf:
                self.set_csrf_token(csrf)
            return True
        return False

    def set_auth_token(self, token: str):
        self.jwt_token = token

    def set_csrf_token(self, token: str):
        self.csrf_token = token

    def request(
        self,
        method: str,
        path: str,
        json_body: Optional[Dict[str, Any]] = None,
        headers: Optional[Dict[str, str]] = None,
        timeout: float = 5.0,
    ) -> Tuple[int, Dict[str, Any], Dict[str, str]]:
        url = f"{self.base_url}{path}"
        req_headers = {"User-Agent": "AetherFlow-E2E-Harness/4.0.0"}
        if path.endswith("/auth/refresh"):
            req_headers["X-Requested-With"] = "XMLHttpRequest"
        if headers:
            req_headers.update(headers)

        if self.jwt_token:
            req_headers["Authorization"] = f"Bearer {self.jwt_token}"
        if self.csrf_token:
            req_headers["X-CSRF-Token"] = self.csrf_token

        data = None
        if json_body is not None:
            data = json.dumps(json_body).encode("utf-8")
            req_headers["Content-Type"] = "application/json"

        req = urllib.request.Request(
            url, data=data, headers=req_headers, method=method.upper()
        )
        try:
            with self.opener.open(req, timeout=timeout) as resp:
                resp_code = resp.status
                resp_headers = dict(resp.headers)
                resp_data = resp.read().decode("utf-8")
                try:
                    resp_json = json.loads(resp_data)
                except Exception:
                    resp_json = {"raw": resp_data}
                if resp_code == 200 and isinstance(resp_json, dict):
                    if path.endswith("/auth/refresh") and resp_json.get("token") and self.jwt_token:
                        self.jwt_token = resp_json.get("token")
                    elif path.endswith("/auth/login"):
                        self.jwt_token = resp_json.get("token")
                return resp_code, resp_json, resp_headers
        except urllib.error.HTTPError as e:
            err_code = e.code
            err_headers = dict(e.headers)
            err_data = e.read().decode("utf-8")
            try:
                err_json = json.loads(err_data)
            except Exception:
                err_json = {"raw": err_data}
            return err_code, err_json, err_headers
        except Exception as e:
            return 0, {"error": str(e)}, {}

    def is_server_reachable(self, timeout: float = 1.0) -> bool:
        code, _, _ = self.request("GET", "/health/ready", timeout=timeout)
        return code in [200, 404]
