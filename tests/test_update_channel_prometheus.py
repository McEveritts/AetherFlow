"""Update-channel tests for installpackage-prometheus (Stable / Nightly RC; node_exporter stays stable)."""
import hashlib
import io
import json
from pathlib import Path
import sys
import tarfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


PROM_REPO = "prometheus/prometheus"
NE_REPO = "prometheus/node_exporter"
STABLE_VER = "3.17.0"
NIGHTLY_RC = "3.18.0-rc.0"
OLDER_RC = "3.17.0-rc.1"
NE_STABLE_VER = "1.8.2"
NE_RC_VER = "1.9.0-rc.0"


CURL_MOCK = r'''#!/usr/bin/env python3
import json
import os
import pathlib
import sys
import urllib.parse

root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps(["curl", *args]) + "\n")

for idx, arg in enumerate(args):
    if arg in ("-K", "--config") and idx + 1 < len(args) and args[idx + 1] == "-":
        sys.stdin.read()

url = next((a for a in reversed(args) if a.startswith("http")), "")
out_path = None
for opt in ("-o", "--output"):
    if opt in args:
        out_path = args[args.index(opt) + 1]

state = json.loads((root / "mock-github.json").read_text(encoding="utf-8"))

if any("127.0.0.1" in a for a in args):
    if "-w" in args:
        sys.stdout.write("200")
    elif url.endswith("/api/v1/status/buildinfo"):
        prom_bin = root / "usr/local/bin/prometheus"
        live_ver = prom_bin.read_text(encoding="utf-8").strip().splitlines()[-1] if prom_bin.exists() else ""
        sys.stdout.write(json.dumps({"status": "success", "data": {"version": live_ver}}))
    elif url.endswith("/metrics"):
        ne_bin = root / "usr/local/bin/node_exporter"
        ne_ver = ne_bin.read_text(encoding="utf-8").strip().splitlines()[-1] if ne_bin.exists() else ""
        sys.stdout.write(f'node_exporter_build_info{{version="{ne_ver}"}} 1\n')
    elif out_path and out_path != "/dev/null":
        pathlib.Path(out_path).write_text("ok\n", encoding="utf-8")
    else:
        sys.stdout.write("ok\n")
    sys.exit(0)

if "-w" in args and "%{url_effective}" in args[args.index("-w") + 1]:
    for repo, info in state["repos"].items():
        if url == f"https://github.com/{repo}/releases/latest":
            sys.stdout.write(f"https://github.com/{repo}/releases/tag/{info['latest_tag']}")
            sys.exit(0)
    sys.exit(22)

for repo, info in state["repos"].items():
    api_prefix = f"https://api.github.com/repos/{repo}/releases"
    if url.startswith(api_prefix):
        parsed = urllib.parse.urlsplit(url)
        path = parsed.path
        qs = urllib.parse.parse_qs(parsed.query)
        if path.endswith("/releases/latest"):
            rel = next((r for r in info["releases"] if r["tag_name"] == info["latest_tag"]), None)
            if rel is None:
                sys.exit(22)
            sys.stdout.write(json.dumps(rel))
            sys.exit(0)
        if "/releases/tags/" in path:
            req_tag = urllib.parse.unquote(path.split("/releases/tags/", 1)[1])
            rel = next((r for r in info["releases"] if r["tag_name"] == req_tag), None)
            if rel is None:
                sys.exit(22)
            sys.stdout.write(json.dumps(rel))
            sys.exit(0)
        page = int((qs.get("page") or ["1"])[0])
        payload = info["releases"] if page == 1 else []
        if out_path and out_path != "/dev/null":
            pathlib.Path(out_path).write_text(json.dumps(payload), encoding="utf-8")
        else:
            sys.stdout.write(json.dumps(payload))
        sys.exit(0)

    dl_prefix = f"https://github.com/{repo}/releases/download/"
    if url.startswith(dl_prefix):
        rel_part = url.split("/releases/download/", 1)[1]
        tag, _, asset_name = rel_part.partition("/")
        file_path = info.get("asset_files", {}).get(f"{tag}/{asset_name}")
        if not file_path:
            sys.exit(22)
        data = pathlib.Path(file_path).read_bytes()
        if out_path and out_path != "/dev/null":
            pathlib.Path(out_path).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(out_path).write_bytes(data)
        else:
            sys.stdout.buffer.write(data)
        sys.exit(0)

sys.exit(22)
'''


class PrometheusUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("prometheus")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            curl_path = directory / "curl"
            curl_path.write_text(CURL_MOCK, encoding="utf-8")
            curl_path.chmod(0o755)
            jq_path = directory / "jq"
            jq_path.write_text("#!/bin/sh\nexec /usr/bin/jq \"$@\"\n", encoding="utf-8")
            jq_path.chmod(0o755)
        self._build_releases()

    def _make_prom_tar(self, ver: str) -> tuple[Path, str]:
        root_dir = f"prometheus-{ver}.linux-amd64"
        tar_path = self.root / "artifacts" / f"{root_dir}.tar.gz"
        tar_path.parent.mkdir(parents=True, exist_ok=True)
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as tar:
            for name in ("prometheus", "promtool"):
                payload = f"#!/bin/sh\n# {name}\n{ver}\n".encode("utf-8")
                info = tarfile.TarInfo(f"{root_dir}/{name}")
                info.size, info.mode = len(payload), 0o755
                tar.addfile(info, io.BytesIO(payload))
        data = buf.getvalue()
        tar_path.write_bytes(data)
        return tar_path, hashlib.sha256(data).hexdigest()

    def _make_ne_tar(self, ver: str) -> tuple[Path, str]:
        root_dir = f"node_exporter-{ver}.linux-amd64"
        tar_path = self.root / "artifacts" / f"{root_dir}.tar.gz"
        tar_path.parent.mkdir(parents=True, exist_ok=True)
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as tar:
            payload = f"#!/bin/sh\n# node_exporter\n{ver}\n".encode("utf-8")
            info = tarfile.TarInfo(f"{root_dir}/node_exporter")
            info.size, info.mode = len(payload), 0o755
            tar.addfile(info, io.BytesIO(payload))
        data = buf.getvalue()
        tar_path.write_bytes(data)
        return tar_path, hashlib.sha256(data).hexdigest()

    def _build_releases(self, *, omit_nightly_digest: bool = False):
        prom_releases, prom_assets = [], {}
        prom_specs = [
            (f"v{NIGHTLY_RC}", True, False, "2026-12-16T10:00:00Z", not omit_nightly_digest),
            (f"v{STABLE_VER}", False, False, "2026-12-11T09:08:54Z", True),
            ("v3.13.7", False, False, "2026-12-12T17:47:15Z", True),  # newer published_at LTS: must not beat 3.18.0-rc.0
            (f"v{OLDER_RC}", True, False, "2026-12-08T16:29:04Z", True),
            ("v3.99.0-rc.0", True, True, "2026-12-17T00:00:00Z", True),  # draft
            ("v3.99.0-beta.0", True, False, "2026-12-17T00:00:00Z", True),  # non-RC tag: excluded by tag_pattern
        ]
        for tag, prerelease, draft, published_at, include_digest in prom_specs:
            ver = tag.lstrip("v")
            tar_path, sha = self._make_prom_tar(ver)
            asset_name = f"prometheus-{ver}.linux-amd64.tar.gz"
            prom_assets[f"{tag}/{asset_name}"] = str(tar_path)
            asset = {
                "name": asset_name,
                "browser_download_url": f"https://github.com/{PROM_REPO}/releases/download/{tag}/{asset_name}",
            }
            if include_digest:
                asset["digest"] = f"sha256:{sha}"
            prom_releases.append({
                "tag_name": tag,
                "prerelease": prerelease,
                "draft": draft,
                "published_at": published_at,
                "assets": [asset],
            })

        ne_releases, ne_assets = [], {}
        for tag, prerelease in ((f"v{NE_RC_VER}", True), (f"v{NE_STABLE_VER}", False)):
            ver = tag.lstrip("v")
            tar_path, sha = self._make_ne_tar(ver)
            asset_name = f"node_exporter-{ver}.linux-amd64.tar.gz"
            ne_assets[f"{tag}/{asset_name}"] = str(tar_path)
            ne_releases.append({
                "tag_name": tag,
                "prerelease": prerelease,
                "draft": False,
                "published_at": "2026-12-01T00:00:00Z",
                "assets": [{
                    "name": asset_name,
                    "browser_download_url": f"https://github.com/{NE_REPO}/releases/download/{tag}/{asset_name}",
                    "digest": f"sha256:{sha}",
                }],
            })

        self.fixture.file("mock-github.json", json.dumps({
            "repos": {
                PROM_REPO: {"latest_tag": f"v{STABLE_VER}", "releases": prom_releases, "asset_files": prom_assets},
                NE_REPO: {"latest_tag": f"v{NE_STABLE_VER}", "releases": ne_releases, "asset_files": ne_assets},
            }
        }))

    def run_install(self, **env):
        return self.fixture.run(
            "install",
            AF_CERTBOT_SYNC_BIN=str(self.root / "missing-certbot-sync"),
            **env,
        )

    def receipt(self) -> str:
        return (self.root / "etc/prometheus/.af-version").read_text(encoding="utf-8").strip()

    def ne_installed_version(self) -> str:
        return (self.root / "usr/local/bin/node_exporter").read_text(encoding="utf-8").strip().splitlines()[-1]

    def test_stable_behaviour_unchanged(self):
        res = self.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        self.assertEqual(self.ne_installed_version(), NE_STABLE_VER)

    def test_nightly_without_target_version_selects_rc_and_keeps_node_exporter_stable(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_RC)
        self.assertEqual(self.ne_installed_version(), NE_STABLE_VER)

    def test_nightly_with_target_version_installs_exact_rc_and_keeps_node_exporter_stable(self):
        res = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=OLDER_RC,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), OLDER_RC)
        self.assertEqual(self.ne_installed_version(), NE_STABLE_VER)

    def test_channel_switch_receipt_transition(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_RC)

        refused = self.run_install(AF_UPDATE_CHANNEL="stable", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual(self.receipt(), NIGHTLY_RC)

        refused_install_switch = self.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertNotEqual(refused_install_switch.returncode, 0)
        self.assertIn("Refusing to downgrade", refused_install_switch.stdout + refused_install_switch.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_RC)

        switched = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)

    def test_fail_closed_on_missing_digest_bad_version_and_invalid_channel(self):
        bad_ch = self.run_install(AF_UPDATE_CHANNEL="rc")
        self.assertNotEqual(bad_ch.returncode, 0)

        for bad_ver in ("../evil", "3.18.0-beta.0", "latest", "3.18.0-rc.0;id"):
            with self.subTest(bad_ver=bad_ver):
                res = self.run_install(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res.returncode, 0)

        self._build_releases(omit_nightly_digest=True)
        no_digest = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(no_digest.returncode, 0)
        self.assertFalse((self.root / "etc/prometheus/.af-version").exists())

        no_digest_pinned = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_RC,
        )
        self.assertNotEqual(no_digest_pinned.returncode, 0)
        self.assertFalse((self.root / "etc/prometheus/.af-version").exists())


if __name__ == "__main__":
    unittest.main()
