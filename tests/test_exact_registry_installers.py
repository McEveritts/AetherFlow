#!/usr/bin/env python3
"""Focused local sandbox regressions for exact-version npm and pip registry installers."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions

REAL_NODE = shutil.which("node")
REAL_NPM = shutil.which("npm")


def make_npm_tarball(name: str, version: str, bin_name: str, reported_version: str | None = None) -> bytes:
    cli_version = reported_version or version
    pkg = {
        "name": name,
        "version": version,
        "bin": {bin_name: "cli.js"},
    }
    cli = (
        "#!/usr/bin/env node\n"
        f"console.log({json.dumps(cli_version)});\n"
    )
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        for rel, text, mode in (
            ("package/package.json", json.dumps(pkg), 0o644),
            ("package/cli.js", cli, 0o755),
        ):
            payload = text.encode("utf-8")
            info = tarfile.TarInfo(rel)
            info.size = len(payload)
            info.mode = mode
            tar.addfile(info, io.BytesIO(payload))
    return buf.getvalue()


class _LocalNpmRegistry:
    """Minimal offline loopback npm registry serving exact tarballs and packuments."""

    def __init__(self, packages: dict[str, dict[str, tuple[bytes, str]]]):
        # packages[pkg_name][advertised_ver] = (tarball_bytes, dist_tag_or_empty)
        self.packages = packages
        self.server: ThreadingHTTPServer | None = None
        self.thread: threading.Thread | None = None

    def __enter__(self) -> str:
        registry = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                return

            def do_GET(self):
                host = f"http://127.0.0.1:{self.server.server_port}"
                path = self.path.split("?", 1)[0]
                if path.startswith("/tarballs/"):
                    key = path[len("/tarballs/"):]
                    for pkg_name, versions in registry.packages.items():
                        for ver, (blob, _, _) in versions.items():
                            slug = f"{pkg_name.replace('/', '_')}-{ver}.tgz"
                            if key == slug:
                                self.send_response(200)
                                self.send_header("Content-Type", "application/octet-stream")
                                self.send_header("Content-Length", str(len(blob)))
                                self.end_headers()
                                self.wfile.write(blob)
                                return
                    self.send_response(404)
                    self.end_headers()
                    return

                decoded = path.lstrip("/").replace("%2f", "/").replace("%2F", "/")
                if decoded in registry.packages:
                    versions = registry.packages[decoded]
                    dist_tags = {}
                    ver_meta = {}
                    for ver, (_, tag, bin_name) in versions.items():
                        slug = f"{decoded.replace('/', '_')}-{ver}.tgz"
                        ver_meta[ver] = {
                            "name": decoded,
                            "version": ver,
                            "bin": {bin_name: "cli.js"},
                            "dist": {"tarball": f"{host}/tarballs/{slug}"},
                        }
                        if tag:
                            dist_tags[tag] = ver
                    body = json.dumps({
                        "name": decoded,
                        "dist-tags": dist_tags,
                        "versions": ver_meta,
                    }).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return

                self.send_response(404)
                self.end_headers()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        return f"http://127.0.0.1:{self.server.server_port}"

    def __exit__(self, exc_type, exc, tb):
        if self.server is not None:
            self.server.shutdown()
            self.server.server_close()
        if self.thread is not None:
            self.thread.join(timeout=5)


class SharedRegistryVersionGuardTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-reg-guards-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.helpers = self.root / "helpers.sh"
        self.helpers.write_text(
            common_functions(
                "queue_app_version",
                "commit_app_versions",
                "write_app_version",
            )
        )

    def run_bash(self, body: str, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        script = f'set -euo pipefail\nsource "{self.helpers}"\nprint_error() {{ printf "%s\\n" "$*" >&2; }}\n{body}\n'
        merged = {**os.environ, **(env or {})}
        return subprocess.run(["bash", "-c", script], env=merged, capture_output=True, text=True, timeout=15)

    def test_normalize_exact_registry_version_accepts_supported_tags_and_rejects_invalid(self):
        npm_valid = {
            "4.7.0": "4.7.0",
            "v4.7.0": "4.7.0",
            "V4.4.3": "4.4.3",
            "release-4.5.2": "4.5.2",
            "Release-v4.5.2": "4.5.2",
            "version-4.7.0": "4.7.0",
            "rel-4.7.0": "4.7.0",
            "ver-v4.7.0": "4.7.0",
            " 4.7.0 ": "4.7.0",
            "4.5.2-rc.1": "4.5.2-rc.1",
            "4.5.2-beta.0+build.1": "4.5.2-beta.0+build.1",
        }
        for raw, expected in npm_valid.items():
            with self.subTest(ecosystem="npm", raw=raw):
                res = self.run_bash(f'af_normalize_exact_registry_version npm {json.dumps(raw)}')
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(res.stdout.strip(), expected)

        npm_invalid = [
            "", "   ", "latest", "next", "canary", "stable", "v", "release-",
            "4.7", "^4.7.0", "~4.7.0", ">=4.7.0", "4.7.x", "4.7.*",
            "4.7.0 || 4.8.0", "4.7.0;id", "../4.7.0", "@jesec/flood@4.7.0",
            "https://evil.test/pkg.tgz", "--registry=https://evil.test",
        ]
        for raw in npm_invalid:
            with self.subTest(ecosystem="npm_invalid", raw=raw):
                res = self.run_bash(f'af_normalize_exact_registry_version npm {json.dumps(raw)}')
                self.assertNotEqual(res.returncode, 0, f"Should reject npm target {raw!r}")

        pypi_valid = {
            "0.2.7": "0.2.7",
            "v0.2.7": "0.2.7",
            "V0.2.7": "0.2.7",
            "release-0.2.7": "0.2.7",
            "Release-v0.2.7": "0.2.7",
            "version-0.2.7": "0.2.7",
            "0.2.7.1": "0.2.7.1",
            "0.3.0rc1": "0.3.0rc1",
            "0.3.0a1": "0.3.0a1",
            "0.3.0b2": "0.3.0b2",
            "0.2.7.post1": "0.2.7.post1",
            "0.2.7.dev0": "0.2.7.dev0",
            "1!0.2.7": "1!0.2.7",
        }
        for raw, expected in pypi_valid.items():
            with self.subTest(ecosystem="pypi", raw=raw):
                res = self.run_bash(f'af_normalize_exact_registry_version pypi {json.dumps(raw)}')
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(res.stdout.strip(), expected)

        pypi_invalid = [
            "", "   ", "latest", "stable", "v", "release-", "0.2.*",
            ">=0.2.7", "==0.2.7", "~=0.2.7", "0.2.7,<=0.3.0",
            "0.2.7;id", "../0.2.7", "https://evil.test/unmanic.whl",
            "--index-url=https://evil.test", "0.2.7[extra]",
        ]
        for raw in pypi_invalid:
            with self.subTest(ecosystem="pypi_invalid", raw=raw):
                res = self.run_bash(f'af_normalize_exact_registry_version pypi {json.dumps(raw)}')
                self.assertNotEqual(res.returncode, 0, f"Should reject pypi target {raw!r}")


@unittest.skipUnless(REAL_NODE and REAL_NPM and shutil.which("bash"), "Requires Bash, Node.js, and npm")
class RealLocalNpmRegistryTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-local-npm-reg-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.helpers = self.root / "helpers.sh"
        self.helpers.write_text(common_functions("node_build", "install_npm_app", "replace_app_tree"))
        self.log = self.root / "install.log"

    def run_install_npm(self, registry_url: str, package: str, app_dir: Path, exe: Path, **extra_env):
        script = '''set -euo pipefail
source "$1"
print_error() { printf '%s\\n' "$*" >&2; }
log_info() { printf '%s\\n' "$*"; }
install_npm_app "$2" "$3" "$4"
'''
        env = {
            **os.environ,
            "LOGFILE": str(self.log),
            "npm_config_cache": str(self.root / "npm-cache"),
            "npm_config_registry": registry_url,
            "npm_config_audit": "false",
            "npm_config_fund": "false",
            "npm_config_update_notifier": "false",
            **extra_env,
        }
        return subprocess.run(
            ["bash", "-c", script, "test", str(self.helpers), package, str(app_dir), str(exe)],
            env=env, capture_output=True, text=True, timeout=120,
        )

    def test_install_npm_app_pins_exact_version_and_rejects_unavailable_or_tampered_package(self):
        packages = {
            "flood": {
                "4.16.3": (make_npm_tarball("flood", "4.16.3", "flood"), "", "flood"),
                "4.16.4": (make_npm_tarball("flood", "4.16.4", "flood"), "latest", "flood"),
                # Advertised as 4.16.2 in registry metadata, but tarball carries 4.16.4 in package.json.
                "4.16.2": (make_npm_tarball("flood", "4.16.4", "flood"), "", "flood"),
            },
            "@jesec/flood": {
                "0.0.0-master.01f5a4a": (
                    make_npm_tarball("@jesec/flood", "0.0.0-master.01f5a4a", "flood"),
                    "latest",
                    "flood",
                ),
            },
            "thelounge": {
                "4.4.3": (make_npm_tarball("thelounge", "4.4.3", "thelounge"), "", "thelounge"),
                "4.5.2": (make_npm_tarball("thelounge", "4.5.2", "thelounge"), "latest", "thelounge"),
            },
        }
        with _LocalNpmRegistry(packages) as registry_url:
            flood_dir = self.root / "opt/flood"
            flood_bin = self.root / "usr/local/bin/flood"
            res = self.run_install_npm(registry_url, "flood@4.16.3", flood_dir, flood_bin)
            self.assertEqual(res.returncode, 0, res.stderr + (self.log.read_text() if self.log.exists() else ""))
            self.assertEqual(subprocess.check_output([str(flood_bin)], text=True).strip(), "4.16.3")
            self.assertEqual(
                json.loads((flood_dir / "node_modules/flood/package.json").read_text())["version"],
                "4.16.3",
            )

            # Unavailable version fails cleanly and preserves prior 4.16.3 runtime.
            missing = self.run_install_npm(registry_url, "flood@9.9.9", flood_dir, flood_bin)
            self.assertNotEqual(missing.returncode, 0)
            self.assertEqual(subprocess.check_output([str(flood_bin)], text=True).strip(), "4.16.3")
            self.assertFalse(list((self.root / "opt").glob("flood.af-build.*")))
            self.assertFalse(list((self.root / "opt").glob("flood.af-backup.*")))

            # Tampered tarball whose package.json mismatches requested 4.16.2 is rejected before swap.
            tampered = self.run_install_npm(registry_url, "flood@4.16.2", flood_dir, flood_bin)
            self.assertNotEqual(tampered.returncode, 0)
            self.assertIn("does not match requested version", tampered.stderr)
            self.assertEqual(subprocess.check_output([str(flood_bin)], text=True).strip(), "4.16.3")
            self.assertFalse(list((self.root / "opt").glob("flood.af-build.*")))
            self.assertFalse(list((self.root / "opt").glob("flood.af-backup.*")))

            # Non-exact semver range is rejected before invoking npm.
            ranged = self.run_install_npm(registry_url, "flood@^4.16.3", flood_dir, flood_bin)
            self.assertNotEqual(ranged.returncode, 0)
            self.assertEqual(subprocess.check_output([str(flood_bin)], text=True).strip(), "4.16.3")

            # Legacy scoped recovery spec still verifies exact scoped package metadata.
            scoped_dir = self.root / "opt/flood-legacy"
            scoped_bin = self.root / "usr/local/bin/flood-legacy"
            scoped_res = self.run_install_npm(
                registry_url, "@jesec/flood@0.0.0-master.01f5a4a", scoped_dir, self.root / "usr/local/bin/flood"
            )
            self.assertEqual(scoped_res.returncode, 0, scoped_res.stderr)
            self.assertEqual(
                json.loads((scoped_dir / "node_modules/@jesec/flood/package.json").read_text())["version"],
                "0.0.0-master.01f5a4a",
            )
            self.assertFalse(scoped_bin.exists())

            # Bare package name with AF_TARGET_VERSION automatically pins exact version.
            lounge_dir = self.root / "opt/thelounge"
            lounge_bin = self.root / "usr/local/bin/thelounge"
            pinned_env = self.run_install_npm(
                registry_url, "thelounge", lounge_dir, lounge_bin, AF_TARGET_VERSION="Release-v4.4.3"
            )
            self.assertEqual(pinned_env.returncode, 0, pinned_env.stderr)
            self.assertEqual(subprocess.check_output([str(lounge_bin)], text=True).strip(), "4.4.3")

            # Unpinned install still resolves latest cleanly.
            unpinned = self.run_install_npm(registry_url, "flood", flood_dir, flood_bin)
            self.assertEqual(unpinned.returncode, 0, unpinned.stderr)
            self.assertEqual(subprocess.check_output([str(flood_bin)], text=True).strip(), "4.16.4")


if __name__ == "__main__":
    unittest.main()
