"""
Tier 2: Boundary & Corner Cases (Adversarial Verification)
Features:
- B01: Rust Directory Browser Handler Boundaries
- B02: Auth Session Refresh Boundaries
- B03: Profile Password Boundaries
- B04: Profile Avatar Boundaries
- B05: Ingress Configuration CRUD Boundaries
- B06: System Topology Boundaries
"""

import os

from ..framework import TestCase, CodebaseInspector, AetherFlowApiClient

ROUTES_RS = "backend-rs/crates/af-api/src/routes.rs"
AUTH_RS = "backend-rs/crates/af-api/src/auth.rs"
INTELLIGENCE_RS = "backend-rs/crates/af-api/src/intelligence.rs"


class TestB01PathTraversalAttackBlocked(TestCase):
    def __init__(self):
        super().__init__("T2_B01_01", "F01", 2, "Path traversal attempt ('../../etc/passwd') is strictly blocked with 400/403")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, _, _ = client.request("GET", "/api/v1/auth/fs?path=../../etc/passwd")
            self.assert_true(code in [400, 403, 404], f"Expected 400 or 403 for path traversal, got {code}")
        else:
            handler = inspector.read_file(ROUTES_RS)
            self.assert_true(bool(handler and "fs::canonicalize" in handler and "is_fs_path_allowed" in handler), "B01: routes.rs must sanitize paths against traversal")


class TestB01NullByteInjectionBlocked(TestCase):
    def __init__(self):
        super().__init__("T2_B01_02", "F01", 2, "Null byte injection in path query parameter is rejected")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, _, _ = client.request("GET", "/api/v1/auth/fs?path=/mnt%00test")
            self.assert_true(code in [400, 403, 404], f"Expected 400 for null byte, got {code}")
        else:
            fs_browser = inspector.read_file("backend-rs/crates/af-api/src/routes/fs_browser.rs") or ""
            self.assert_true(
                "contains('\\0')" in fs_browser and "INVALID_PATH" in fs_browser,
                "B01: fs_browser.rs must explicitly reject null bytes in path queries",
            )
            af_files_path = inspector.read_file("backend-rs/crates/af-files/src/path.rs") or ""
            af_files_lib = inspector.read_file("backend-rs/crates/af-files/src/lib.rs") or ""
            self.assert_true(
                "path contains NUL byte" in af_files_path and "path contains NUL" in af_files_lib,
                "B01: af-files crate must reject NUL bytes in confined path validation",
            )


class TestB01PathOutsideAllowedRootsRejected(TestCase):
    def __init__(self):
        super().__init__("T2_B01_03", "F01", 2, "Paths outside allowlisted roots (/root, /boot) return HTTP 403 Forbidden")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, _, _ = client.request("GET", "/api/v1/auth/fs?path=/root")
            self.assert_status_code(code, 403)
        else:
            handler = inspector.read_file(ROUTES_RS)
            self.assert_true(bool(handler and "get_allowed_fs_roots" in handler and "is_fs_path_allowed" in handler), "B01: routes.rs must enforce allowed root prefixes")


class TestB01EmptyPathQueryRejected(TestCase):
    def __init__(self):
        super().__init__("T2_B01_04", "F01", 2, "Empty path query parameter returns HTTP 400 Bad Request")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, _, _ = client.request("GET", "/api/v1/auth/fs?path=")
            self.assert_status_code(code, 400)
        else:
            handler = inspector.read_file(ROUTES_RS)
            self.assert_true(bool(handler and "browse_host_directories" in handler and "raw_path.is_empty()" in handler), "B01: Empty path query must return 400")


class TestB01NonExistentPathReturns404(TestCase):
    def __init__(self):
        super().__init__("T2_B01_05", "F01", 2, "Valid path format pointing to non-existent directory returns HTTP 404")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, _, _ = client.request("GET", "/api/v1/auth/fs?path=/mnt/non_existent_dir_99999")
            self.assert_status_code(code, 404)
        else:
            handler = inspector.read_file(ROUTES_RS)
            self.assert_true(bool(handler and "browse_host_directories" in handler and "StatusCode::NOT_FOUND" in handler), "B01: Non-existent path must return 404")


class TestB02MissingCredentialsRejected(TestCase):
    def __init__(self):
        super().__init__("T2_B02_02", "F02", 2, "Refresh request with zero auth cookies or headers returns HTTP 401")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            unauth_client = AetherFlowApiClient(client.base_url)
            code, _, _ = unauth_client.request("POST", "/api/v1/auth/refresh")
            self.assert_status_code(code, 401)
        else:
            sessions = inspector.read_file("backend-rs/crates/af-api/src/auth/sessions.rs") or ""
            mw_tests = inspector.read_file("backend-rs/crates/af-api/src/auth/middleware_tests.rs") or ""
            self.assert_true(
                "resolve_raw_token(&headers)" in sessions
                and "StatusCode::UNAUTHORIZED" in sessions
                and "No session token provided" in sessions
                and "nested_refresh_suffixes_require_authentication_and_csrf" in mw_tests,
                "B02: sessions.rs must reject missing refresh credentials with 401 and auth tests must cover unauthenticated refresh",
            )


class TestB02MalformedCookieRejected(TestCase):
    def __init__(self):
        super().__init__("T2_B02_05", "F02", 2, "Garbage cookie string in aetherflow_session returns HTTP 401 without 500 panic")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            unauth_client = AetherFlowApiClient(client.base_url)
            code, _, _ = unauth_client.request("POST", "/api/v1/auth/refresh", headers={"Cookie": "aetherflow_session=!!!not_a_valid_jwt!!!"})
            self.assert_status_code(code, 401)
        else:
            tokens = inspector.read_file("backend-rs/crates/af-api/src/auth/tokens.rs") or ""
            middleware = inspector.read_file("backend-rs/crates/af-api/src/auth/middleware.rs") or ""
            self.assert_true(
                "pub fn decode_session_claims" in tokens
                and "let Ok(claims) = decode_session_claims(&token, false) else" in middleware
                and "StatusCode::UNAUTHORIZED" in middleware,
                "B02: tokens.rs must decode JWTs fallibly and auth middleware must return 401 on invalid cookies",
            )


def get_tests():
    return [
        TestB01PathTraversalAttackBlocked(),
        TestB01NullByteInjectionBlocked(),
        TestB01PathOutsideAllowedRootsRejected(),
        TestB01EmptyPathQueryRejected(),
        TestB01NonExistentPathReturns404(),
        TestB02MissingCredentialsRejected(),
        TestB02MalformedCookieRejected(),
    ]
