"""Contract of e2e/static-server.mjs, which stands in for aetherflow-api in fixture-backed browser specs."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
API_SOURCE = ROOT / "backend-rs/crates/af-api/src"
SPECS = ROOT / "e2e/tests/e2e"
NODE = os.environ.get("NODE", shutil.which("node") or "node")

BUNDLE = {
    "index.html": b"<!doctype html>app",
    "app-0123abcd.js": b"plain",
    "app-0123abcd.js.br": b"brotli",
    "app-0123abcd.js.gz": b"gzip",
    "app_bg-0123abcd.wasm": b"\0asm",
    "sw.js": b"worker",
    "manifest.json": b"{}",
    "icon-192.png": b"png",
    "locales/en.txt": b"hello",
}

HARNESS = r"""
import http from 'node:http';
import { pathToFileURL } from 'node:url';
const [module, dist, requests] = process.argv.slice(1);
const { startStaticServer } = await import(pathToFileURL(module));
const { url, close } = await startStaticServer(dist).catch((error) => {
  console.error(error.stack);
  process.exit(3);
});
const { hostname, port } = new URL(url);
const answers = [];
for (const { path, method = 'GET', encoding = '', host } of JSON.parse(requests)) {
  answers.push(await new Promise((resolve, reject) => {
    const headers = { 'accept-encoding': encoding, ...(host && { host }) };
    http.request({ hostname, port, path, method, headers }, (response) => {
      const parts = [];
      response.on('data', (part) => parts.push(part));
      response.on('end', () => resolve({
        status: response.statusCode, headers: response.headers, body: Buffer.concat(parts).toString('latin1'), port,
      }));
    }).on('error', reject).end();
  }));
}
await close();
console.log(JSON.stringify(answers));
"""


def serve(dist, *requests):
    return subprocess.run(
        [NODE, "--input-type=module", "--eval", HARNESS, str(ROOT / "e2e/static-server.mjs"), str(dist), json.dumps(requests)],
        capture_output=True,
        text=True,
        timeout=60,
    )


class StaticServerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temporary.cleanup)
        cls.dist = Path(temporary.name).resolve() / "dist"
        for name, content in BUNDLE.items():
            (cls.dist / name).parent.mkdir(parents=True, exist_ok=True)
            (cls.dist / name).write_bytes(content)
        (cls.dist.parent / "outside.txt").write_text("private", encoding="utf-8")
        (cls.dist / "link.txt").symlink_to(cls.dist.parent / "outside.txt")

    def ask(self, *requests):
        result = serve(self.dist, *requests)
        self.assertEqual(0, result.returncode, result.stderr)
        return json.loads(result.stdout)

    def test_security_headers_are_the_ones_the_api_sends(self):
        source = (API_SOURCE / "routes.rs").read_text(encoding="utf-8")
        middleware = source.split("pub async fn security_headers_middleware", 1)[1].split("\npub ", 1)[0]
        policy = re.search(r'format!\(\s*"(default-src \'self\';[^"]+)"', middleware)
        self.assertIsNotNone(policy, "the page's Content-Security-Policy moved; update this test and the server")
        refused = re.findall(r'"(default-src \'none\'; frame-ancestors[^"]+)"', middleware)

        page, api = self.ask({"path": "/"}, {"path": "/api/v1/public/nothing"})
        host = f"127.0.0.1:{page['port']}"
        self.assertEqual(
            policy.group(1).replace("{connect_src}", f"'self' ws://{host} wss://{host}"),
            page["headers"]["content-security-policy"],
        )
        self.assertIn(api["headers"]["content-security-policy"], refused)
        for name in ("Strict-Transport-Security", "X-XSS-Protection", "Referrer-Policy", "Permissions-Policy",
                     "X-API-Version", "X-Content-Type-Options"):
            value = re.search(rf'"{name}",\s*HeaderValue::from_static\(\s*"([^"]+)"', middleware)
            self.assertIsNotNone(value, name)
            self.assertEqual(value.group(1), page["headers"][name.lower()], name)

    def test_cache_rules_are_the_ones_the_api_sends(self):
        source = (API_SOURCE / "embed.rs").read_text(encoding="utf-8")
        rules = dict(re.findall(r'const (IMMUTABLE|NO_CACHE): &str = "([^"]+)"', source))
        self.assertIn('"public, max-age=3600"', source)
        expected = {
            "/": rules["NO_CACHE"],
            "/login": rules["NO_CACHE"],
            "/sw.js": rules["NO_CACHE"],
            "/manifest.json": rules["NO_CACHE"],
            "/locales/en.txt": rules["NO_CACHE"],
            "/nothing.js": rules["NO_CACHE"],
            "/app-0123abcd.js": rules["IMMUTABLE"],
            "/app_bg-0123abcd.wasm": rules["IMMUTABLE"],
            "/icon-192.png": "public, max-age=3600",
        }
        answers = self.ask(*({"path": path} for path in expected))
        self.assertEqual(expected, {path: answer["headers"]["cache-control"] for path, answer in zip(expected, answers)})

    def test_compressed_files_follow_the_accepted_encodings(self):
        cases = {
            "gzip, deflate, br, zstd": ("br", "brotli"),
            "gzip, deflate": ("gzip", "gzip"),
            "br;q=0, gzip;q=0.5": ("gzip", "gzip"),
            "*": ("br", "brotli"),
            "": (None, "plain"),
        }
        answers = self.ask(*({"path": "/app-0123abcd.js", "encoding": encoding} for encoding in cases))
        for (encoding, expected), answer in zip(cases.items(), answers):
            with self.subTest(encoding=encoding):
                self.assertEqual(expected, (answer["headers"].get("content-encoding"), answer["body"]))
                self.assertEqual("text/javascript", answer["headers"]["content-type"])
        self.assertEqual(406, self.ask({"path": "/icon-192.png", "encoding": "identity;q=0"})[0]["status"])

    def test_pages_fall_back_to_the_app_and_files_do_not(self):
        app = [*self.ask({"path": "/login"}, {"path": "/share/abc?x=1"}, {"path": "//"})]
        self.assertEqual([(200, "<!doctype html>app")] * 3, [(answer["status"], answer["body"]) for answer in app])
        missing = ["/nothing.js", "/assets/x", "/fonts", "/a/../index.html", "/%2e%2e/outside.txt", "/link.txt", "/%00",
                   "/%zz", "/health/ready"]
        for path, answer in zip(missing, self.ask(*({"path": path} for path in missing))):
            with self.subTest(path=path):
                self.assertEqual((404, "not_found"), (answer["status"], json.loads(answer["body"])["error"]))
        refused = self.ask({"path": "/", "method": "POST"}, {"path": "/", "host": "example.com"})
        self.assertEqual([405, 400], [answer["status"] for answer in refused])

    def test_unmocked_api_calls_are_answered_as_if_signed_out(self):
        expected = {
            "/api/v1/auth/session": 401,
            "/api/auth/session": 401,
            "/api/v1/admin/users": 401,
            "/api/v1/peers/1/services": 401,
            "/plugins/example/ui": 401,
            "/api/v1/public/nothing": 404,
            "/api": 404,
            "/ws/live": 404,
        }
        answers = self.ask(*({"path": path} for path in expected))
        self.assertEqual(expected, {path: answer["status"] for path, answer in zip(expected, answers)})
        self.assertTrue(all(answer["headers"]["content-type"] == "application/json" for answer in answers))

    def test_a_missing_bundle_is_one_line_that_says_how_to_get_one(self):
        nowhere = self.dist / "nowhere"
        result = serve(nowhere)
        self.assertEqual((3, 1), (result.returncode, result.stderr.count("\n")), result.stderr)
        self.assertIn(f'No web bundle in {nowhere}. Run "bash scripts/build_wasm_frontend.sh --fast --stage"', result.stderr)

    def test_every_live_spec_stops_without_an_api(self):
        specs = sorted(SPECS.glob("*.live.spec.ts"))
        self.assertTrue(specs)
        for spec in specs:
            with self.subTest(spec=spec.name):
                self.assertTrue(spec.read_text(encoding="utf-8").startswith("import './support/live';\n"))


if __name__ == "__main__":
    unittest.main()
