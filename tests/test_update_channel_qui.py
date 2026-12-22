"""Update-channel tests for installpackage-qui (Stable / Nightly)."""
import hashlib
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


REPO = "autobrr/qui"
STABLE_VER = "1.38.0"
NIGHTLY_VER = "1.39.0-nightly.20261217"
NIGHTLY_OLDER = "1.39.0-nightly.20261216"
PROMOTED_STABLE = "1.39.0"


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
    elif out_path and out_path != "/dev/null":
        pathlib.Path(out_path).write_text("ok\n", encoding="utf-8")
    else:
        sys.stdout.write("ok\n")
    sys.exit(0)

if "-w" in args and "%{url_effective}" in args[args.index("-w") + 1]:
    if url.endswith("/releases/latest"):
        sys.stdout.write(f"https://github.com/{state['repo']}/releases/tag/{state['latest_tag']}")
        sys.exit(0)
    sys.exit(22)

if url.startswith(f"https://api.github.com/repos/{state['repo']}/releases"):
    parsed = urllib.parse.urlsplit(url)
    path = parsed.path
    qs = urllib.parse.parse_qs(parsed.query)
    if path.endswith("/releases/latest"):
        rel = next((r for r in state["releases"] if r["tag_name"] == state["latest_tag"]), None)
        if rel is None:
            sys.exit(22)
        sys.stdout.write(json.dumps(rel))
        sys.exit(0)
    if "/releases/tags/" in path:
        req_tag = urllib.parse.unquote(path.split("/releases/tags/", 1)[1])
        rel = next((r for r in state["releases"] if r["tag_name"] == req_tag), None)
        if rel is None:
            sys.exit(22)
        sys.stdout.write(json.dumps(rel))
        sys.exit(0)
    page = int((qs.get("page") or ["1"])[0])
    payload = state["releases"] if page == 1 else []
    if out_path and out_path != "/dev/null":
        pathlib.Path(out_path).write_text(json.dumps(payload), encoding="utf-8")
    else:
        sys.stdout.write(json.dumps(payload))
    sys.exit(0)

if url.startswith(f"https://github.com/{state['repo']}/releases/download/"):
    rel_part = url.split("/releases/download/", 1)[1]
    tag, _, asset_name = rel_part.partition("/")
    file_path = state.get("asset_files", {}).get(f"{tag}/{asset_name}")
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


class QuiUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("qui")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        for rel in ("packages/common.sh", "opt/AetherFlow/packages/common.sh"):
            path = self.root / rel
            text = path.read_text(encoding="utf-8")
            lines = [ln for ln in text.splitlines() if "AF_FIXTURE_VERSION" not in ln or not ln.startswith("github_latest_tag() {")]
            path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            curl_path = directory / "curl"
            curl_path.write_text(CURL_MOCK, encoding="utf-8")
            curl_path.chmod(0o755)
        self._build_releases()

    def _build_releases(self, *, omit_nightly_digest: bool = False, latest_tag: str = f"v{STABLE_VER}", include_promoted: bool = False):
        tar_path = self.root / "release.tar.gz"
        sha = hashlib.sha256(tar_path.read_bytes()).hexdigest()
        releases = []
        asset_files = {}
        specs = [
            (f"v{NIGHTLY_VER}", True, False, "2026-12-17T02:56:14Z", not omit_nightly_digest),
            (f"v{NIGHTLY_OLDER}", True, False, "2026-12-16T02:50:17Z", True),
            (f"v{STABLE_VER}", False, False, "2026-12-12T13:40:39Z", True),
            ("v1.99.0-beta.1", True, False, "2026-12-17T05:00:00Z", True),  # excluded by tag_pattern
            ("v1.99.0-nightly.20261217", True, True, "2026-12-17T06:00:00Z", True),  # draft
        ]
        if include_promoted:
            specs.insert(0, (f"v{PROMOTED_STABLE}", False, False, "2026-12-20T00:00:00Z", True))
        for tag, prerelease, draft, published_at, include_digest in specs:
            ver = tag.lstrip("v")
            asset_name = f"qui_{ver}_linux_x86_64.tar.gz"
            asset_files[f"{tag}/{asset_name}"] = str(tar_path)
            asset = {
                "name": asset_name,
                "browser_download_url": f"https://github.com/{REPO}/releases/download/{tag}/{asset_name}",
            }
            if include_digest:
                asset["digest"] = f"sha256:{sha}"
            releases.append({
                "tag_name": tag,
                "prerelease": prerelease,
                "draft": draft,
                "published_at": published_at,
                "assets": [asset],
            })
        self.fixture.file("mock-github.json", json.dumps({
            "repo": REPO,
            "latest_tag": latest_tag,
            "releases": releases,
            "asset_files": asset_files,
        }))

    def run_install(self, **env):
        return self.fixture.run(
            "install",
            AF_CERTBOT_SYNC_BIN=str(self.root / "missing-certbot-sync"),
            **env,
        )

    def receipt(self) -> str:
        return (self.root / "var/lib/qui/.af-version").read_text(encoding="utf-8").strip()

    def config_toml(self) -> str:
        return (self.root / "var/lib/qui/config.toml").read_text(encoding="utf-8")

    def test_stable_behaviour_unchanged_and_self_update_disabled_above_tables(self):
        res = self.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        cfg = self.config_toml()
        self.assertIn("disableSelfUpdate = true", cfg)
        self.assertIn("checkForUpdates = false", cfg)

        # Retained config with a [section] table and flipped flags gets fixed at top level.
        cfg_path = self.root / "var/lib/qui/config.toml"
        cfg_path.write_text(
            'host = "127.0.0.1"\nport = 7476\nsessionSecret = "keep-me"\n'
            'disableSelfUpdate = false\ncheckForUpdates = true\n\n'
            '[oidc]\nenabled = false\n',
            encoding="utf-8",
        )
        res2 = self.run_install(AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        updated = self.config_toml()
        head, _, tail = updated.partition("[oidc]")
        self.assertIn("disableSelfUpdate = true", head)
        self.assertIn("checkForUpdates = false", head)
        self.assertIn('sessionSecret = "keep-me"', head)
        self.assertIn("enabled = false", tail)

    def test_nightly_without_target_version_picks_latest_nightly(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)
        self.assertIn("disableSelfUpdate = true", self.config_toml())

    def test_nightly_with_target_version_installs_exact_nightly(self):
        res = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_OLDER,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_OLDER)

    def test_channel_switch_and_prerelease_to_final_promotion(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        # SemVer prerelease -> final succeeds cleanly with AF_VERSION_SCHEME=semver.
        self._build_releases(latest_tag=f"v{PROMOTED_STABLE}", include_promoted=True)
        promoted = self.run_install(AF_UPDATE_CHANNEL="stable", AF_VERSION_SCHEME="semver")
        self.assertEqual(promoted.returncode, 0, promoted.stdout + promoted.stderr)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)

        # Switching back to older stable requires AF_CHANNEL_SWITCH=1.
        self._build_releases(latest_tag=f"v{STABLE_VER}", include_promoted=False)
        refused = self.run_install(AF_UPDATE_CHANNEL="stable", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)

        refused_install_switch = self.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertNotEqual(refused_install_switch.returncode, 0)
        self.assertIn("Refusing to downgrade", refused_install_switch.stdout + refused_install_switch.stderr)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)

        switched = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)

    def test_fail_closed_on_missing_digest_bad_version_and_invalid_channel(self):
        bad_ch = self.run_install(AF_UPDATE_CHANNEL="beta")
        self.assertNotEqual(bad_ch.returncode, 0)

        for bad_ver in ("../evil", "1.39.0-beta.1", "latest", "1.39.0-nightly.20261217;id"):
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
        self.assertFalse((self.root / "var/lib/qui/.af-version").exists())

        no_digest_pinned = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
        )
        self.assertNotEqual(no_digest_pinned.returncode, 0)
        self.assertFalse((self.root / "var/lib/qui/.af-version").exists())


if __name__ == "__main__":
    unittest.main()
