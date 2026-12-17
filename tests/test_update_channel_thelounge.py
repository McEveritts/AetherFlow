"""Update-channel tests for installpackage-thelounge (Stable / Nightly pre-release)."""
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


REPO = "thelounge/thelounge"
STABLE_VER = "4.5.2"
NIGHTLY_VER = "4.6.0-pre.2"
NIGHTLY_OLDER = "4.6.0-pre.1"
PROMOTED_STABLE = "4.6.0"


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
if url.startswith(f"https://api.github.com/repos/{state['repo']}/releases"):
    parsed = urllib.parse.urlsplit(url)
    qs = urllib.parse.parse_qs(parsed.query)
    page = int((qs.get("page") or ["1"])[0])
    payload = state["releases"] if page == 1 else []
    if out_path and out_path != "/dev/null":
        pathlib.Path(out_path).write_text(json.dumps(payload), encoding="utf-8")
    else:
        sys.stdout.write(json.dumps(payload))
    sys.exit(0)

sys.exit(22)
'''

NPM_MOCK = r'''#!/usr/bin/env python3
import json
import os
import pathlib
import sys

root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps(["npm", *args]) + "\n")

if os.environ.get("MOCK_NPM_INTEGRITY_FAIL") == "1":
    sys.stderr.write("npm error code EINTEGRITY\nnpm error sha512 integrity checksum failed\n")
    sys.exit(1)

if "--prefix" not in args:
    sys.exit(0)

prefix = pathlib.Path(args[args.index("--prefix") + 1])
spec = args[-1]
if "@" in spec and not spec.startswith("@"):
    pkg_name, req_ver = spec.rsplit("@", 1)
else:
    pkg_name, req_ver = spec, ""

ver = req_ver or os.environ.get("MOCK_NPM_LATEST", "4.5.2")
pkg_ver = os.environ.get("MOCK_NPM_TAMPERED_VER") or ver
pkg_dir = prefix / "node_modules" / pkg_name
pkg_dir.mkdir(parents=True, exist_ok=True)
(pkg_dir / "package.json").write_text(json.dumps({"name": pkg_name, "version": pkg_ver}), encoding="utf-8")

bin_dir = prefix / "node_modules" / ".bin"
bin_dir.mkdir(parents=True, exist_ok=True)
cli = bin_dir / "thelounge"
cli.write_text(f"#!/bin/sh\nprintf 'v%s\\n' {json.dumps(pkg_ver)}\n", encoding="utf-8")
cli.chmod(0o755)
sys.exit(0)
'''

NODE_MOCK = r'''#!/usr/bin/env python3
import json
import os
import pathlib
import subprocess
import sys

root = pathlib.Path(os.environ["AF_FIXTURE_ROOT"])
args = sys.argv[1:]
with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps(["node", *args]) + "\n")

if "-v" in args and not any("thelounge" in a for a in args):
    print("v22.14.0")
    sys.exit(0)
if any("thelounge" in a for a in args) and "-v" in args:
    bin_path = next(a for a in args if "thelounge" in a)
    out = subprocess.check_output([bin_path, "-v"], text=True)
    sys.stdout.write(out)
    sys.exit(0)
if any("DatabaseSync" in a for a in args):
    sys.exit(0)
if any("process.argv" in a for a in args):
    username = args[-1]
    target = root / "var/lib/thelounge/users" / f"{username}.json"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text('{"password":"fixture-hash"}\n', encoding="utf-8")
    sys.exit(0)
sys.exit(0)
'''


class TheLoungeUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("thelounge")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        for rel in ("packages/common.sh", "opt/AetherFlow/packages/common.sh"):
            path = self.root / rel
            text = path.read_text(encoding="utf-8")
            lines = [ln for ln in text.splitlines() if "AF_FIXTURE_VERSION" not in ln or not ln.startswith("github_latest_tag() {")]
            path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        for directory in (self.fixture.commands, self.root / "usr/bin", self.root / "usr/sbin"):
            for name, content in (("curl", CURL_MOCK), ("npm", NPM_MOCK), ("node", NODE_MOCK)):
                p = directory / name
                p.write_text(content, encoding="utf-8")
                p.chmod(0o755)
        self._build_releases()

    def _build_releases(self):
        releases = [
            {"tag_name": f"v{NIGHTLY_VER}", "prerelease": True, "draft": False, "published_at": "2026-10-17T06:45:42Z", "assets": []},
            {"tag_name": f"v{NIGHTLY_OLDER}", "prerelease": True, "draft": False, "published_at": "2026-07-22T17:20:13Z", "assets": []},
            {"tag_name": f"v{STABLE_VER}", "prerelease": False, "draft": False, "published_at": "2026-07-12T01:19:30Z", "assets": []},
            {"tag_name": "v4.9.0-alpha.1", "prerelease": True, "draft": False, "published_at": "2026-10-20T00:00:00Z", "assets": []},  # excluded by tag_pattern
            {"tag_name": "v4.9.0-pre.1", "prerelease": True, "draft": True, "published_at": "2026-10-21T00:00:00Z", "assets": []},  # draft
        ]
        self.fixture.file("mock-github.json", json.dumps({"repo": REPO, "releases": releases}))

    def run_install(self, **env):
        return self.fixture.run(
            "install",
            AF_CERTBOT_SYNC_BIN=str(self.root / "missing-certbot-sync"),
            MOCK_NPM_LATEST=env.pop("MOCK_NPM_LATEST", STABLE_VER),
            **env,
        )

    def receipt(self) -> str:
        return (self.root / "var/lib/thelounge/.af-version").read_text(encoding="utf-8").strip()

    def npm_specs(self) -> list[str]:
        cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
        return [cmd[-1] for cmd in cmds if cmd and cmd[0] == "npm" and "install" in cmd]

    def test_stable_behaviour_unchanged(self):
        res = self.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        self.assertIn("thelounge", self.npm_specs())

    def test_nightly_without_target_version_resolves_newest_prerelease(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)
        self.assertIn(f"thelounge@{NIGHTLY_VER}", self.npm_specs())

    def test_nightly_with_target_version_pins_exact_prerelease(self):
        res = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=f"v{NIGHTLY_OLDER}",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_OLDER)
        self.assertIn(f"thelounge@{NIGHTLY_OLDER}", self.npm_specs())

    def test_channel_switch_and_prerelease_to_final_promotion(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        # SemVer prerelease -> final succeeds without AF_CHANNEL_SWITCH.
        promoted = self.run_install(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=PROMOTED_STABLE,
        )
        self.assertEqual(promoted.returncode, 0, promoted.stdout + promoted.stderr)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)

        # Switching back to older stable requires AF_CHANNEL_SWITCH=1.
        refused = self.run_install(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=STABLE_VER,
        )
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual(self.receipt(), PROMOTED_STABLE)

        switched = self.run_install(
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=STABLE_VER,
        )
        self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)

    def test_fail_closed_on_integrity_mismatch_bad_version_and_invalid_channel(self):
        bad_ch = self.run_install(AF_UPDATE_CHANNEL="next")
        self.assertNotEqual(bad_ch.returncode, 0)

        for bad_ver in ("next", "latest", "../evil", "4.6.0-alpha.1", "^4.6.0-pre.2", "4.6.0-pre.2;id"):
            with self.subTest(bad_ver=bad_ver):
                res = self.run_install(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res.returncode, 0)

        integrity_fail = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            MOCK_NPM_INTEGRITY_FAIL="1",
        )
        self.assertNotEqual(integrity_fail.returncode, 0)
        self.assertFalse((self.root / "var/lib/thelounge/.af-version").exists())

        tampered = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_VER,
            MOCK_NPM_TAMPERED_VER=STABLE_VER,
        )
        self.assertNotEqual(tampered.returncode, 0)
        self.assertFalse((self.root / "var/lib/thelounge/.af-version").exists())


if __name__ == "__main__":
    unittest.main()
