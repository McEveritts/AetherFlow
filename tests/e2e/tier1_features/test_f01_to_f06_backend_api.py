"""
Tier 1: Live Feature Coverage (Category-Partition & Happy Paths)
Features:
- F01: Rust Directory Browser Handler
- F02: Auth Session Refresh
- F06: System Topology Endpoint
"""

import os
from urllib.parse import quote

from ..framework import AetherFlowApiClient, TestCase


class TestF01DirectoryListingValidPath(TestCase):
    def __init__(self):
        super().__init__(
            "T1_F01_01",
            "F01",
            1,
            "Directory listing returns entries array and path metadata for allowed path",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        code, body, _ = client.request("GET", "/api/v1/auth/fs?path=/mnt")
        self.assert_status_code(code, 200)
        self.assert_in("entries", body)
        self.assert_in("current_path", body)
        self.assert_in("parent_path", body)


class TestF01EntryMetadataStructure(TestCase):
    def __init__(self):
        super().__init__(
            "T1_F01_03",
            "F01",
            1,
            "Each directory entry contains name, path, is_dir, size, mod_time, and accurate parent_path",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        fixture = os.environ.get("AETHERFLOW_E2E_FS_FIXTURE")
        self.assert_true(
            bool(fixture),
            "AETHERFLOW_E2E_FS_FIXTURE is required for directory-entry coverage",
        )
        parent = os.path.join(os.path.realpath(fixture), "storage")
        nested = os.path.join(parent, "media")
        code, body, _ = client.request(
            "GET", "/api/v1/auth/fs?path=" + quote(nested, safe="/")
        )
        self.assert_status_code(code, 200)
        self.assert_equal(body.get("current_path"), nested)
        self.assert_equal(body.get("parent_path"), parent)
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


class TestF01CompatibilityAlias(TestCase):
    def __init__(self):
        super().__init__(
            "T1_F01_05",
            "F01",
            1,
            "Compatibility alias /api/fs routes to the Rust filesystem browser",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        code, _, _ = client.request("GET", "/api/fs?path=/mnt")
        self.assert_status_code(code, 200)


class TestF02SubsequentAuthWithRotatedToken(TestCase):
    def __init__(self):
        super().__init__(
            "T1_F02_04",
            "F02",
            1,
            "Rotated token successfully authenticates subsequent requests",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        code, body, _ = client.request("POST", "/api/v1/auth/refresh")
        self.assert_status_code(code, 200)
        self.assert_equal(body.get("status"), "success")
        new_token = body.get("token")
        self.assert_true(bool(new_token), "Expected non-empty JWT token in refresh response")
        self.assert_true(body.get("expires_at", 0) > 0, "expires_at must be positive epoch timestamp")
        user = body.get("user", {})
        self.assert_in("username", user)
        self.assert_in("role", user)
        client.set_auth_token(new_token)
        sec_code, _, _ = client.request("GET", "/api/v1/auth/sessions")
        self.assert_status_code(sec_code, 200)


class TestF06TopologyNodesAndLinksSchema(TestCase):
    def __init__(self):
        super().__init__(
            "T1_F06_02",
            "F06",
            1,
            "Topology response structure includes nodes and links arrays",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        code, body, _ = client.request("GET", "/api/v1/auth/system/topology")
        self.assert_status_code(code, 200)
        self.assert_in("nodes", body)
        self.assert_in("links", body)


def get_tests():
    return [
        TestF01DirectoryListingValidPath(),
        TestF01EntryMetadataStructure(),
        TestF01CompatibilityAlias(),
        TestF02SubsequentAuthWithRotatedToken(),
        TestF06TopologyNodesAndLinksSchema(),
    ]
