"""
Tier 1: Feature Coverage (Category-Partition & Happy Paths)
Features:
- F01: Rust Directory Browser Handler
- F02: Auth Session Refresh
- F03: Profile Password Mutation
- F04: Profile Avatar Mutation
- F05: Ingress Configuration CRUD
- F06: System Topology Endpoint
"""

import os
from urllib.parse import quote

from ..framework import TestCase, CodebaseInspector, AetherFlowApiClient

ROUTES_RS = "backend-rs/crates/af-api/src/routes.rs"
AUTH_RS = "backend-rs/crates/af-api/src/auth.rs"
DB_RS = "backend-rs/crates/af-db/src/lib.rs"
INTELLIGENCE_RS = "backend-rs/crates/af-api/src/intelligence.rs"
MIDDLEWARES_RS = "backend-rs/crates/af-api/src/middlewares.rs"


class TestF01DirectoryListingValidPath(TestCase):
    def __init__(self):
        super().__init__("T1_F01_01", "F01", 1, "Directory listing returns entries array and path metadata for allowed path")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, body, _ = client.request("GET", "/api/v1/auth/fs?path=/mnt")
            self.assert_status_code(code, 200)
            self.assert_in("entries", body)
            self.assert_in("current_path", body)
            self.assert_in("parent_path", body)
        else:
            has_route = inspector.check_route_registered("GET", "/fs") or inspector.check_rust_symbol(ROUTES_RS, r'\.route\("/fs"')
            handler_code = inspector.read_file(ROUTES_RS)
            has_handler = bool(handler_code and "browse_directories" in handler_code)
            self.assert_true(has_route and has_handler, "F01: GET /api/v1/auth/fs handler must be registered in af-api routes.rs")


class TestF01ParentPathCalculation(TestCase):
    def __init__(self):
        super().__init__("T1_F01_02", "F01", 1, "Parent path is accurately computed for nested subdirectories")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            fixture = os.environ.get("AETHERFLOW_E2E_FS_FIXTURE")
            self.assert_true(bool(fixture), "AETHERFLOW_E2E_FS_FIXTURE is required for nested filesystem coverage")
            parent = os.path.join(os.path.realpath(fixture), "storage")
            nested = os.path.join(parent, "media")
            code, body, _ = client.request("GET", "/api/v1/auth/fs?path=" + quote(nested, safe="/"))
            self.assert_status_code(code, 200)
            self.assert_equal(body.get("current_path"), nested)
            self.assert_equal(body.get("parent_path"), parent)
        else:
            handler_code = inspector.read_file(ROUTES_RS)
            self.assert_true(bool(handler_code and "browse_host_directories" in handler_code and '"parent_path"' in handler_code), "F01: routes.rs browse_host_directories must compute parent_path")


class TestF01EntryMetadataStructure(TestCase):
    def __init__(self):
        super().__init__("T1_F01_03", "F01", 1, "Each directory entry contains name, path, is_dir, size, and mod_time")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            fixture = os.environ.get("AETHERFLOW_E2E_FS_FIXTURE")
            self.assert_true(bool(fixture), "AETHERFLOW_E2E_FS_FIXTURE is required for directory-entry coverage")
            nested = os.path.join(os.path.realpath(fixture), "storage", "media")
            code, body, _ = client.request("GET", "/api/v1/auth/fs?path=" + quote(nested, safe="/"))
            self.assert_status_code(code, 200)
            entries = body.get("entries", [])
            matching = [entry for entry in entries if entry.get("name") == "fixture.txt"]
            self.assert_equal(len(matching), 1, "Fixture file must be returned")
            entry = matching[0]
            for field in ("name", "path", "is_dir", "size", "mod_time"):
                self.assert_in(field, entry)
            self.assert_equal(entry["path"], os.path.join(nested, "fixture.txt"))
            self.assert_equal(entry["is_dir"], False)
            self.assert_true(isinstance(entry["size"], int) and entry["size"] > 0)
            self.assert_true(isinstance(entry["mod_time"], str) and bool(entry["mod_time"]))
        else:
            handler_code = inspector.read_file(ROUTES_RS)
            self.assert_true(bool(handler_code and "is_dir" in handler_code and "mod_time" in handler_code), "F01: Directory entry payload must include name, is_dir, size, mod_time")


class TestF01CompatibilityAlias(TestCase):
    def __init__(self):
        super().__init__("T1_F01_05", "F01", 1, "Compatibility alias /api/fs routes to the Rust filesystem browser")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, _, _ = client.request("GET", "/api/fs?path=/mnt")
            self.assert_status_code(code, 200)
        else:
            routes = inspector.read_file(ROUTES_RS)
            self.assert_true(bool(routes and '/fs' in routes and 'compat_routes' in routes), "F01: /api/fs compat route must be registered for frontend PathSelector compatibility")


class TestF02SessionRefreshValidCredentials(TestCase):
    def __init__(self):
        super().__init__("T1_F02_01", "F02", 1, "Valid session cookie returns new JWT token with HTTP 200")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, body, _ = client.request("POST", "/api/v1/auth/refresh")
            self.assert_status_code(code, 200)
            self.assert_equal(body.get("status"), "success")
            self.assert_true(bool(body.get("token")), "Expected non-empty JWT token in refresh response")
        else:
            routes = inspector.read_file(ROUTES_RS)
            self.assert_true(bool(routes and '/auth/refresh' in routes and '/refresh' in routes), "F02: POST /api/v1/auth/refresh must be registered in routes.rs")


class TestF02SessionRefreshExpiryUpdated(TestCase):
    def __init__(self):
        super().__init__("T1_F02_02", "F02", 1, "Refresh response includes updated future expires_at timestamp")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, body, _ = client.request("POST", "/api/v1/auth/refresh")
            self.assert_status_code(code, 200)
            self.assert_true(body.get("expires_at", 0) > 0, "expires_at must be positive epoch timestamp")
        else:
            auth_code = inspector.read_file(AUTH_RS)
            self.assert_true(bool(auth_code and "refresh_session_for_peer_blocking" in auth_code and "expires_at" in auth_code), "F02: refresh_session_for_peer_blocking must return expires_at in JSON payload")


class TestF02SessionRefreshUserPayload(TestCase):
    def __init__(self):
        super().__init__("T1_F02_03", "F02", 1, "Refresh response includes user object with id, username, and role")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, body, _ = client.request("POST", "/api/v1/auth/refresh")
            self.assert_status_code(code, 200)
            user = body.get("user", {})
            self.assert_in("username", user)
            self.assert_in("role", user)
        else:
            auth_code = inspector.read_file(AUTH_RS)
            self.assert_true(bool(auth_code and "refresh_session_for_peer_blocking" in auth_code and "user" in auth_code), "F02: refresh handler must include user identity payload")


class TestF02SubsequentAuthWithRotatedToken(TestCase):
    def __init__(self):
        super().__init__("T1_F02_04", "F02", 1, "Rotated token successfully authenticates subsequent requests")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, body, _ = client.request("POST", "/api/v1/auth/refresh")
            self.assert_status_code(code, 200)
            new_token = body.get("token")
            client.set_auth_token(new_token)
            sec_code, _, _ = client.request("GET", "/api/v1/auth/sessions")
            self.assert_status_code(sec_code, 200)
        else:
            auth_code = inspector.read_file(AUTH_RS)
            self.assert_true(bool(auth_code and "create_session_jwt_in_conn" in auth_code and "refresh_session_for_peer_blocking" in auth_code), "F02: Refresh handler must issue valid verifiable JWT tokens")


class TestF06TopologyNodesAndLinksSchema(TestCase):
    def __init__(self):
        super().__init__("T1_F06_02", "F06", 1, "Topology response structure includes nodes and links arrays")

    def run(self, inspector: CodebaseInspector, client: AetherFlowApiClient, mode: str = "contract"):
        if mode == "live" and client.is_server_reachable():
            code, body, _ = client.request("GET", "/api/v1/auth/system/topology")
            self.assert_status_code(code, 200)
            self.assert_in("nodes", body)
            self.assert_in("links", body)
        else:
            handler = inspector.read_file(INTELLIGENCE_RS)
            self.assert_true(bool(handler and "get_system_topology" in handler and "links" in handler), "F06: System topology handler must exist and return nodes and links")


def get_tests():
    return [
        TestF01DirectoryListingValidPath(),
        TestF01ParentPathCalculation(),
        TestF01EntryMetadataStructure(),
        TestF01CompatibilityAlias(),
        TestF02SessionRefreshValidCredentials(),
        TestF02SessionRefreshExpiryUpdated(),
        TestF02SessionRefreshUserPayload(),
        TestF02SubsequentAuthWithRotatedToken(),
        TestF06TopologyNodesAndLinksSchema(),
    ]
