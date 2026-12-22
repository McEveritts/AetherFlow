"""Update-channel tests for installpackage-ombi (Stable / Nightly develop)."""
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


REPO = "Ombi-app/Ombi"
STABLE_VER = "4.53.10"
NIGHTLY_VER = "4.60.20"
NIGHTLY_OLDER = "4.60.19"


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


class OmbiUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("ombi")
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

    def _build_releases(self, *, omit_nightly_digest: bool = False):
        tar_path = self.root / "release.tar.gz"
        sha = hashlib.sha256(tar_path.read_bytes()).hexdigest()
        releases = []
        asset_files = {}
        specs = [
            (f"v{NIGHTLY_VER}", True, False, "2026-11-06T10:48:44Z", not omit_nightly_digest),
            (f"v{NIGHTLY_OLDER}", True, False, "2026-11-06T09:27:27Z", True),
            (f"v{STABLE_VER}", False, False, "2026-05-30T20:43:03Z", True),
            ("v4.99.0", True, True, "2026-12-01T00:00:00Z", True),  # draft
        ]
        for tag, prerelease, draft, published_at, include_digest in specs:
            asset_name = "linux-x64.tar.gz"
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
            "latest_tag": f"v{STABLE_VER}",
            "releases": releases,
            "asset_files": asset_files,
        }))

    def _seed_settings_db(self, auto_update: bool = True, branch: int = 0) -> Path:
        db_path = self.root / "etc/Ombi/OmbiSettings.db"
        db_path.parent.mkdir(parents=True, exist_ok=True)
        conn = sqlite3.connect(db_path)
        try:
            conn.execute(
                "CREATE TABLE IF NOT EXISTS GlobalSettings ("
                "Id INTEGER PRIMARY KEY AUTOINCREMENT, Content TEXT, SettingsName TEXT)"
            )
            conn.execute("DELETE FROM GlobalSettings")
            conn.execute(
                "INSERT INTO GlobalSettings (SettingsName, Content) VALUES (?, ?)",
                ("UpdateSettings", json.dumps({"AutoUpdateEnabled": auto_update, "TestMode": True})),
            )
            conn.execute(
                "INSERT INTO GlobalSettings (SettingsName, Content) VALUES (?, ?)",
                ("OmbiSettings", json.dumps({"Branch": branch, "BaseUrl": "/ombi"})),
            )
            conn.commit()
        finally:
            conn.close()
        return db_path

    def _read_settings(self, db_path: Path) -> dict[str, dict]:
        conn = sqlite3.connect(db_path)
        try:
            rows = conn.execute("SELECT SettingsName, Content FROM GlobalSettings").fetchall()
            return {name: json.loads(content) for name, content in rows}
        finally:
            conn.close()

    def run_install(self, **env):
        return self.fixture.run(
            "install",
            AF_CERTBOT_SYNC_BIN=str(self.root / "missing-certbot-sync"),
            **env,
        )

    def receipt(self) -> str:
        return (self.root / "opt/Ombi/.af-version").read_text(encoding="utf-8").strip()

    def test_stable_behaviour_unchanged_and_updater_synced(self):
        db_path = self._seed_settings_db(auto_update=True, branch=0)
        res = self.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        settings = self._read_settings(db_path)
        self.assertFalse(settings["UpdateSettings"]["AutoUpdateEnabled"])
        self.assertFalse(settings["UpdateSettings"]["TestMode"])
        self.assertEqual(settings["OmbiSettings"]["Branch"], 1)
        self.assertEqual(settings["OmbiSettings"]["BaseUrl"], "/ombi")

    def test_nightly_without_target_version_and_branch_synced(self):
        db_path = self._seed_settings_db(auto_update=True, branch=1)
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)
        settings = self._read_settings(db_path)
        self.assertFalse(settings["UpdateSettings"]["AutoUpdateEnabled"])
        self.assertEqual(settings["OmbiSettings"]["Branch"], 0)

    def test_nightly_with_target_version_installs_exact_develop_build(self):
        res = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_OLDER,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_OLDER)

    def test_channel_switch_receipt_and_branch_sync(self):
        db_path = self._seed_settings_db(auto_update=True, branch=1)
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)
        self.assertEqual(self._read_settings(db_path)["OmbiSettings"]["Branch"], 0)

        refused = self.run_install(AF_UPDATE_CHANNEL="stable", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        refused_install_switch = self.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertNotEqual(refused_install_switch.returncode, 0)
        self.assertIn("Refusing to downgrade", refused_install_switch.stdout + refused_install_switch.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        switched = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        settings = self._read_settings(db_path)
        self.assertFalse(settings["UpdateSettings"]["AutoUpdateEnabled"])
        self.assertEqual(settings["OmbiSettings"]["Branch"], 1)

    def test_fail_closed_on_missing_digest_bad_version_and_invalid_channel(self):
        bad_ch = self.run_install(AF_UPDATE_CHANNEL="develop")
        self.assertNotEqual(bad_ch.returncode, 0)

        for bad_ver in ("../evil", "4.60.20;id", "latest", "4.60.20-alpha"):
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
        self.assertFalse((self.root / "opt/Ombi/.af-version").exists())

        no_digest_pinned = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
        )
        self.assertNotEqual(no_digest_pinned.returncode, 0)
        self.assertFalse((self.root / "opt/Ombi/.af-version").exists())


if __name__ == "__main__":
    unittest.main()
