"""Update-channel tests for installpackage-emby (Stable / Nightly beta)."""
import hashlib
import json
from pathlib import Path
import shutil
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


REPO = "MediaBrowser/Emby.Releases"
STABLE_VER = "4.10.3.0"
NIGHTLY_VER = "4.11.0.26"
NIGHTLY_OLDER = "4.11.0.24"
FUTURE_STABLE = "4.11.0.40"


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
    rel = next((r for r in state["releases"] if r["tag_name"] == tag), None)
    if rel is None:
        sys.exit(22)
    asset_map = state.get("asset_files", {})
    file_path = asset_map.get(f"{tag}/{asset_name}")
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

DPKG_MOCK = r'''#!/usr/bin/env python3
import json
import os
import pathlib
import subprocess
import sys

root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
cmd = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([cmd, *args]) + "\n")

state_path = root / "dpkg-installed.json"
installed = json.loads(state_path.read_text()) if state_path.exists() else {}

if cmd == "dpkg-deb":
    deb_path = pathlib.Path(args[args.index("-f") + 1] if "-f" in args else args[-1])
    meta = json.loads(deb_path.read_text(encoding="utf-8"))
    print(meta["version"])
    sys.exit(0)

if cmd == "dpkg":
    if "--compare-versions" in args:
        sys.exit(subprocess.run(["/usr/bin/dpkg", *args]).returncode)
    if "--print-architecture" in args:
        print("amd64")
        sys.exit(0)
    if "-i" in args:
        deb_path = pathlib.Path(args[args.index("-i") + 1])
        meta = json.loads(deb_path.read_text(encoding="utf-8"))
        installed[meta["package"]] = meta["version"]
        state_path.write_text(json.dumps(installed))
        sys.exit(0)
    sys.exit(0)

if cmd == "dpkg-query":
    pkg = args[-1]
    ver = installed.get(pkg)
    if not ver:
        sys.exit(1)
    if any("db:Status-Status" in a for a in args):
        print(f"installed {ver}")
    else:
        print(ver)
    sys.exit(0)

sys.exit(0)
'''


class EmbyUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("emby")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        # Restore real github_latest_tag so stable/nightly channel helpers run verbatim.
        for rel in ("packages/common.sh", "opt/AetherFlow/packages/common.sh"):
            path = self.root / rel
            text = path.read_text(encoding="utf-8")
            lines = [ln for ln in text.splitlines() if "AF_FIXTURE_VERSION" not in ln or not ln.startswith("github_latest_tag() {")]
            path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        # Install real GitHub-aware curl and stateful dpkg/dpkg-deb/dpkg-query mocks.
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            curl_path = directory / "curl"
            curl_path.write_text(CURL_MOCK, encoding="utf-8")
            curl_path.chmod(0o755)
            for name in ("dpkg", "dpkg-deb", "dpkg-query"):
                p = directory / name
                p.write_text(DPKG_MOCK, encoding="utf-8")
                p.chmod(0o755)
            jq_path = directory / "jq"
            jq_path.write_text("#!/bin/sh\nexec /usr/bin/jq \"$@\"\n", encoding="utf-8")
            jq_path.chmod(0o755)
        self._build_releases()

    def _make_deb(self, ver: str) -> tuple[Path, str]:
        deb = self.root / "artifacts" / f"emby-server-deb_{ver}_amd64.deb"
        deb.parent.mkdir(parents=True, exist_ok=True)
        payload = json.dumps({"package": "emby-server", "version": ver}).encode("utf-8")
        deb.write_bytes(payload)
        return deb, hashlib.sha256(payload).hexdigest()

    def _build_releases(self, *, omit_nightly_digest: bool = False):
        releases = []
        asset_files = {}
        specs = [
            (NIGHTLY_VER, f"{NIGHTLY_VER}-beta", True, False, "2026-12-15T21:17:42Z", not omit_nightly_digest),
            (NIGHTLY_OLDER, f"{NIGHTLY_OLDER}-beta", True, False, "2026-12-09T05:25:42Z", True),
            (STABLE_VER, STABLE_VER, False, False, "2026-12-04T15:34:27Z", True),
            (FUTURE_STABLE, FUTURE_STABLE, False, True, "2026-12-16T00:00:00Z", True),  # draft: must ignore
            ("4.99.0-invalid", "4.99.0-invalid", True, False, "2026-12-16T12:00:00Z", True),  # non-matching tag
        ]
        for tag, name, prerelease, draft, published_at, include_digest in specs:
            ver_clean = tag.lstrip("v")
            deb_path, sha = self._make_deb(ver_clean)
            asset_name = f"emby-server-deb_{tag}_amd64.deb"
            asset_files[f"{tag}/{asset_name}"] = str(deb_path)
            asset = {
                "name": asset_name,
                "browser_download_url": f"https://github.com/{REPO}/releases/download/{tag}/{asset_name}",
            }
            if include_digest:
                asset["digest"] = f"sha256:{sha}"
            releases.append({
                "tag_name": tag,
                "name": name,
                "prerelease": prerelease,
                "draft": draft,
                "published_at": published_at,
                "assets": [asset],
            })
        self.fixture.file("mock-github.json", json.dumps({
            "repo": REPO,
            "latest_tag": STABLE_VER,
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
        return (self.root / "opt/emby-server/.af-version").read_text(encoding="utf-8").strip()

    def system_xml(self) -> str:
        return (self.root / "var/lib/emby/config/system.xml").read_text(encoding="utf-8")

    def test_stable_behaviour_unchanged_and_updater_disabled(self):
        res = self.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        self.assertIn("<EnableAutoUpdate>false</EnableAutoUpdate>", self.system_xml())

        # Existing config with EnableAutoUpdate=true is flipped to false on update.
        xml_path = self.root / "var/lib/emby/config/system.xml"
        xml_path.write_text(
            xml_path.read_text(encoding="utf-8").replace(
                "<EnableAutoUpdate>false</EnableAutoUpdate>",
                "<EnableAutoUpdate>true</EnableAutoUpdate>",
            ),
            encoding="utf-8",
        )
        res2 = self.run_install(AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertIn("<EnableAutoUpdate>false</EnableAutoUpdate>", self.system_xml())
        self.assertNotIn("<EnableAutoUpdate>true</EnableAutoUpdate>", self.system_xml())

    def test_nightly_without_target_version_selects_newest_beta(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)
        self.assertIn("<EnableAutoUpdate>false</EnableAutoUpdate>", self.system_xml())

    def test_nightly_with_target_version_installs_exact_beta(self):
        res = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_OLDER,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_OLDER)

    def test_channel_switch_receipt_allows_transition_and_guards_downgrade(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        # Without AF_CHANNEL_SWITCH=1, switching back to older stable is refused.
        refused = self.run_install(AF_UPDATE_CHANNEL="stable", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        # With AF_CHANNEL_SWITCH=1, the receipt transition is accepted.
        switched = self.run_install(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)

    def test_fail_closed_on_missing_digest_bad_version_and_invalid_channel(self):
        bad_ch = self.run_install(AF_UPDATE_CHANNEL="beta")
        self.assertNotEqual(bad_ch.returncode, 0)
        self.assertFalse((self.root / "opt/emby-server/.af-version").exists())

        for bad_ver in ("../evil", "4.11.0.26;id", "latest", "4.11.0-beta.1"):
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
        self.assertFalse((self.root / "opt/emby-server/.af-version").exists())

        no_digest_pinned = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
        )
        self.assertNotEqual(no_digest_pinned.returncode, 0)
        self.assertFalse((self.root / "opt/emby-server/.af-version").exists())


if __name__ == "__main__":
    unittest.main()
