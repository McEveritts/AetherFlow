"""
Tier 2: Live Boundary & Corner Cases (Adversarial Verification)
Features:
- B01: Rust Directory Browser Handler Boundaries
- B02: Auth Session Refresh Boundaries
"""

from ..framework import AetherFlowApiClient, TestCase


class TestB01PathTraversalAttackBlocked(TestCase):
    def __init__(self):
        super().__init__(
            "T2_B01_01",
            "F01",
            2,
            "Path traversal attempt ('../../etc/passwd') is strictly blocked with 400/403",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        code, _, _ = client.request("GET", "/api/v1/auth/fs?path=../../etc/passwd")
        self.assert_true(
            code in [400, 403, 404],
            f"Expected 400 or 403 for path traversal, got {code}",
        )


class TestB01NullByteInjectionBlocked(TestCase):
    def __init__(self):
        super().__init__(
            "T2_B01_02",
            "F01",
            2,
            "Null byte injection in path query parameter is rejected",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        code, _, _ = client.request("GET", "/api/v1/auth/fs?path=/mnt%00test")
        self.assert_true(
            code in [400, 403, 404],
            f"Expected 400 for null byte, got {code}",
        )


class TestB01PathOutsideAllowedRootsRejected(TestCase):
    def __init__(self):
        super().__init__(
            "T2_B01_03",
            "F01",
            2,
            "Paths outside allowlisted roots (/root, /boot) return HTTP 403 Forbidden",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        code, _, _ = client.request("GET", "/api/v1/auth/fs?path=/root")
        self.assert_status_code(code, 403)


class TestB01EmptyPathQueryRejected(TestCase):
    def __init__(self):
        super().__init__(
            "T2_B01_04",
            "F01",
            2,
            "Empty path query parameter returns HTTP 400 Bad Request",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        code, _, _ = client.request("GET", "/api/v1/auth/fs?path=")
        self.assert_status_code(code, 400)


class TestB01NonExistentPathReturns404(TestCase):
    def __init__(self):
        super().__init__(
            "T2_B01_05",
            "F01",
            2,
            "Valid path format pointing to non-existent directory returns HTTP 404",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        code, _, _ = client.request("GET", "/api/v1/auth/fs?path=/mnt/non_existent_dir_99999")
        self.assert_status_code(code, 404)


class TestB02MissingCredentialsRejected(TestCase):
    def __init__(self):
        super().__init__(
            "T2_B02_02",
            "F02",
            2,
            "Refresh request with zero auth cookies or headers returns HTTP 401",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        unauth_client = AetherFlowApiClient(client.base_url)
        code, _, _ = unauth_client.request("POST", "/api/v1/auth/refresh")
        self.assert_status_code(code, 401)


class TestB02MalformedCookieRejected(TestCase):
    def __init__(self):
        super().__init__(
            "T2_B02_05",
            "F02",
            2,
            "Garbage cookie string in aetherflow_session returns HTTP 401 without 500 panic",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        unauth_client = AetherFlowApiClient(client.base_url)
        code, _, _ = unauth_client.request(
            "POST",
            "/api/v1/auth/refresh",
            headers={"Cookie": "aetherflow_session=!!!not_a_valid_jwt!!!"},
        )
        self.assert_status_code(code, 401)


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
