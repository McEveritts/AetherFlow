"""
Tier 2: Live Boundary & Corner Cases (Adversarial Verification)
Features:
- B32: Rust API and External WASM Build Pipeline Boundaries
"""

from ..framework import AetherFlowApiClient, TestCase


class TestB32SpaFallbackRouteHandling(TestCase):
    def __init__(self):
        super().__init__(
            "T2_B32_02",
            "F32",
            2,
            "External WASM SPA serves deep links and returns 404 for missing assets",
        )

    def run(self, client: AetherFlowApiClient, mode: str = "live"):
        def get(path):
            status, body, headers = client.request(
                "GET", path, headers={"Accept-Encoding": "identity"}
            )
            content_type = next(
                (value for name, value in headers.items() if name.lower() == "content-type"),
                "",
            )
            return status, body, content_type.split(";", 1)[0]

        index = None
        for path in ("/", "/settings/display"):
            status, body, content_type = get(path)
            self.assert_status_code(status, 200, f"B32: {path} must serve the SPA document")
            self.assert_equal(content_type, "text/html", f"B32: {path} must serve HTML")
            if path == "/":
                index = body.get("raw")
                self.assert_true(bool(index), "B32: SPA document must not be empty")
            else:
                self.assert_true(
                    body.get("raw") == index,
                    f"B32: {path} must serve the same document as /",
                )

        for path in ("/assets/aetherflow-e2e-missing", "/aetherflow-e2e-missing.wasm"):
            status, body, content_type = get(path)
            self.assert_status_code(status, 404, f"B32: missing asset {path} must return 404")
            self.assert_equal(
                content_type,
                "application/json",
                f"B32: missing asset {path} must return JSON",
            )
            self.assert_equal(
                body.get("error"),
                "not_found",
                f"B32: {path} must return a not_found error",
            )


def get_tests():
    return [
        TestB32SpaFallbackRouteHandling(),
    ]
