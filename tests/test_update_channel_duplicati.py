"""Update-channel tests for installpackage-duplicati (Stable / Nightly canary)."""
import base64
import hashlib
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


REPO = "duplicati/duplicati"
STABLE_VER = "2.4.1.2"
STABLE_TAG = "v2.4.1.2_stable_2026-11-30"
CANARY_VER = "2.4.2.100"
CANARY_TAG = "v2.4.2.100_canary_2026-12-12"
CANARY_OLDER_VER = "2.4.1.104"
CANARY_OLDER_TAG_NEW = "v2.4.1.104_canary_2026-12-05"
CANARY_OLDER_TAG_OLD = "v2.4.1.104_canary_2026-11-28"
BETA_TAG = "v2.4.2.1_beta_2026-12-16"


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

if any("127.0.0.1" in a for a in args):
    if "-w" in args:
        sys.stdout.write("200")
    elif out_path and out_path != "/dev/null":
        pathlib.Path(out_path).write_text("ok\n", encoding="utf-8")
    else:
        sys.stdout.write("ok\n")
    sys.exit(0)

state = json.loads((root / "mock-github.json").read_text(encoding="utf-8"))

if url.startswith("https://api.github.com/repos/duplicati/duplicati/releases"):
    if state.get("github_down"):
        sys.exit(22)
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

if url.startswith("https://updates.duplicati.com/"):
    if url in state.get("feeds", {}):
        sys.stdout.write(json.dumps(state["feeds"][url]))
        sys.exit(0)
    if url in state.get("feed_files", {}):
        data = pathlib.Path(state["feed_files"][url]).read_bytes()
        if out_path and out_path != "/dev/null":
            pathlib.Path(out_path).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(out_path).write_bytes(data)
        else:
            sys.stdout.buffer.write(data)
        sys.exit(0)
    sys.exit(22)

if url.startswith("https://github.com/duplicati/duplicati/releases/download/"):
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
        meta = json.loads(pathlib.Path(args[args.index("-i") + 1]).read_text(encoding="utf-8"))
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


class DuplicatiUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("duplicati")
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
            for name in ("dpkg", "dpkg-deb", "dpkg-query"):
                p = directory / name
                p.write_text(DPKG_MOCK, encoding="utf-8")
                p.chmod(0o755)
            jq_path = directory / "jq"
            jq_path.write_text("#!/bin/sh\nexec /usr/bin/jq \"$@\"\n", encoding="utf-8")
            jq_path.chmod(0o755)
        self._build_releases()

    def _make_deb(self, tag: str, ver: str) -> tuple[Path, str, str]:
        filename = f"duplicati-{tag.lstrip('v')}-linux-x64-gui.deb"
        deb = self.root / "artifacts" / filename
        deb.parent.mkdir(parents=True, exist_ok=True)
        payload = json.dumps({"package": "duplicati", "version": ver, "tag": tag}).encode("utf-8")
        deb.write_bytes(payload)
        digest = hashlib.sha256(payload).digest()
        return deb, digest.hex(), base64.b64encode(digest).decode("ascii")

    def _build_releases(self, *, omit_canary_digest: bool = False, github_down: bool = False, include_feeds: bool = True):
        releases = []
        asset_files = {}
        feeds = {}
        feed_files = {}
        specs = [
            (BETA_TAG, "2.4.2.1", True, False, "2026-12-16T08:40:36Z", True),  # newer beta must NOT win on canary
            (CANARY_TAG, CANARY_VER, True, False, "2026-12-12T11:51:29Z", not omit_canary_digest),
            (CANARY_OLDER_TAG_NEW, CANARY_OLDER_VER, True, False, "2026-12-05T09:58:35Z", True),
            (CANARY_OLDER_TAG_OLD, CANARY_OLDER_VER, True, False, "2026-11-28T12:57:56Z", True),
            (STABLE_TAG, STABLE_VER, False, False, "2026-11-30T19:14:04Z", True),
            ("v2.9.0.100_canary_2026-12-17", "2.9.0.100", True, True, "2026-12-17T00:00:00Z", True),  # draft
        ]
        for tag, ver, prerelease, draft, published_at, include_digest in specs:
            deb_path, sha_hex, sha_b64 = self._make_deb(tag, ver)
            asset_name = deb_path.name
            asset_files[f"{tag}/{asset_name}"] = str(deb_path)
            asset = {
                "name": asset_name,
                "browser_download_url": f"https://github.com/{REPO}/releases/download/{tag}/{asset_name}",
            }
            if include_digest:
                asset["digest"] = f"sha256:{sha_hex}"
            releases.append({
                "tag_name": tag,
                "prerelease": prerelease,
                "draft": draft,
                "published_at": published_at,
                "assets": [asset],
            })
            if include_feeds and tag == CANARY_TAG:
                feed_url = f"https://updates.duplicati.com/canary/{asset_name}"
                feed_files[feed_url] = str(deb_path)
                entry = {"linux-x64-gui.deb": {"filename": asset_name, "url": feed_url, "sha256": sha_b64}}
                feeds["https://updates.duplicati.com/canary/latest-v2.json"] = entry
                feeds[f"https://updates.duplicati.com/canary/latest-v2-{ver}.json"] = entry
            if include_feeds and tag == STABLE_TAG:
                feed_url = f"https://updates.duplicati.com/stable/{asset_name}"
                feed_files[feed_url] = str(deb_path)
                entry = {"linux-x64-gui.deb": {"filename": asset_name, "url": feed_url, "sha256": sha_b64}}
                feeds["https://updates.duplicati.com/stable/latest-v2.json"] = entry
                feeds[f"https://updates.duplicati.com/stable/latest-v2-{ver}.json"] = entry

        self.fixture.file("mock-github.json", json.dumps({
            "latest_tag": STABLE_TAG,
            "releases": releases,
            "asset_files": asset_files,
            "feeds": feeds,
            "feed_files": feed_files,
            "github_down": github_down,
        }))

    def run_install(self, **env):
        return self.fixture.run(
            "install",
            AF_CERTBOT_SYNC_BIN=str(self.root / "missing-certbot-sync"),
            **env,
        )

    def receipt(self) -> str:
        return (self.root / "var/lib/duplicati/.af-version").read_text(encoding="utf-8").strip()

    def env_map(self) -> dict[str, str]:
        out = {}
        for line in (self.root / "etc/duplicati/duplicati.env").read_text(encoding="utf-8").splitlines():
            if "=" in line and not line.strip().startswith("#"):
                k, v = line.split("=", 1)
                out[k] = v
        return out

    def downloaded_urls(self) -> list[str]:
        cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
        return [a for cmd in cmds if cmd and cmd[0] == "curl" for a in cmd[1:] if a.endswith(".deb")]

    def test_stable_behaviour_unchanged_and_updater_env_synced(self):
        res = self.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        env = self.env_map()
        self.assertEqual(env["AUTOUPDATER_Duplicati_SKIP_UPDATE"], "1")
        self.assertEqual(env["AUTOUPDATER_Duplicati_CHANNEL"], "stable")

    def test_nightly_without_target_version_selects_canary_over_beta(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), CANARY_VER)
        env = self.env_map()
        self.assertEqual(env["AUTOUPDATER_Duplicati_SKIP_UPDATE"], "1")
        self.assertEqual(env["AUTOUPDATER_Duplicati_CHANNEL"], "canary")
        self.assertTrue(any(CANARY_TAG in u for u in self.downloaded_urls()))

    def test_nightly_with_bare_target_version_scans_releases_and_picks_newer_date(self):
        res = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=CANARY_OLDER_VER,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), CANARY_OLDER_VER)
        urls = self.downloaded_urls()
        self.assertTrue(any(CANARY_OLDER_TAG_NEW in u for u in urls), urls)
        self.assertFalse(any(CANARY_OLDER_TAG_OLD in u for u in urls), urls)

    def test_nightly_falls_back_to_verified_canary_feed_when_github_unavailable(self):
        self._build_releases(github_down=True, include_feeds=True)
        res = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=CANARY_VER,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), CANARY_VER)
        self.assertTrue(any("https://updates.duplicati.com/canary/" in u for u in self.downloaded_urls()))

    def test_channel_switch_receipt_and_updater_channel_sync(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), CANARY_VER)
        self.assertEqual(self.env_map()["AUTOUPDATER_Duplicati_CHANNEL"], "canary")

        refused = self.run_install(AF_UPDATE_CHANNEL="stable", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual(self.receipt(), CANARY_VER)

        refused_install_switch = self.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertNotEqual(refused_install_switch.returncode, 0)
        self.assertIn("Refusing to downgrade", refused_install_switch.stdout + refused_install_switch.stderr)
        self.assertEqual(self.receipt(), CANARY_VER)

        switched = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        self.assertEqual(self.env_map()["AUTOUPDATER_Duplicati_CHANNEL"], "stable")
        self.assertEqual(self.env_map()["AUTOUPDATER_Duplicati_SKIP_UPDATE"], "1")

    def test_fail_closed_on_missing_digest_bad_version_and_no_legacy_fallback_on_nightly(self):
        bad_ch = self.run_install(AF_UPDATE_CHANNEL="canary")
        self.assertNotEqual(bad_ch.returncode, 0)

        for bad_ver in ("../evil", "2.4.2.1_beta_2026-12-16", "latest", "2.4.2.100;id", "2.4.2"):
            with self.subTest(bad_ver=bad_ver):
                res = self.run_install(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res.returncode, 0)

        self._build_releases(omit_canary_digest=True, include_feeds=False)
        no_digest = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(no_digest.returncode, 0)
        self.assertFalse((self.root / "var/lib/duplicati/.af-version").exists())

        # Even with AF_ALLOW_RELEASE_FALLBACK=1, nightly must NOT fall back to 2024 beta.
        self._build_releases(github_down=True, include_feeds=False)
        no_legacy = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_ALLOW_RELEASE_FALLBACK="1",
        )
        self.assertNotEqual(no_legacy.returncode, 0)
        self.assertFalse((self.root / "var/lib/duplicati/.af-version").exists())


if __name__ == "__main__":
    unittest.main()
