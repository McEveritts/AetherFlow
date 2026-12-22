"""Update-channel tests for installpackage-nzbget (Stable / Nightly rolling testing tag)."""
import hashlib
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture  # noqa: E402


REPO = "nzbgetcom/nzbget"
STABLE_VER = "26.3"
TESTING_VER = "27.0.0-testing-20261216"
PROMOTED_STABLE = "27.0.0"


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


class NzbGetUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("nzbget")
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

    def _make_run_installer(self, ver: str) -> tuple[Path, str]:
        run_path = self.root / "artifacts" / f"nzbget-{ver}-bin-linux.run"
        run_path.parent.mkdir(parents=True, exist_ok=True)
        script = (
            "#!/bin/sh\n"
            'while [ "$1" != "--destdir" ]; do shift; done\n'
            "shift\n"
            'mkdir -p "$1"\n'
            'cp "$AF_FIXTURE_ROOT/host-command" "$1/nzbget"\n'
            'chmod 755 "$1/nzbget"\n'
            f'printf "ControlPort=6789\\nControlUsername=default\\nControlPassword=default\\nUpdateCheck=stable\\n# ver={ver}\\n" > "$1/nzbget.conf"\n'
        ).encode("utf-8")
        run_path.write_bytes(script)
        return run_path, hashlib.sha256(script).hexdigest()

    def _build_releases(self, *, omit_testing_digest: bool = False, latest_tag: str = f"v{STABLE_VER}", include_promoted: bool = False):
        releases = []
        asset_files = {}

        testing_run, testing_sha = self._make_run_installer(TESTING_VER)
        testing_asset_name = f"nzbget-{TESTING_VER}-bin-linux.run"
        asset_files[f"testing/{testing_asset_name}"] = str(testing_run)
        testing_asset = {
            "name": testing_asset_name,
            "browser_download_url": f"https://github.com/{REPO}/releases/download/testing/{testing_asset_name}",
        }
        if not omit_testing_digest:
            testing_asset["digest"] = f"sha256:{testing_sha}"

        # Include rolling latest-testing and debug assets to ensure we pick ONLY the versioned installer.
        latest_testing_asset = {
            "name": "nzbget-latest-testing-bin-linux.run",
            "browser_download_url": f"https://github.com/{REPO}/releases/download/testing/nzbget-latest-testing-bin-linux.run",
            "digest": f"sha256:{testing_sha}",
        }
        debug_asset = {
            "name": f"nzbget-{TESTING_VER}-bin-linux-debug.run",
            "browser_download_url": f"https://github.com/{REPO}/releases/download/testing/nzbget-{TESTING_VER}-bin-linux-debug.run",
            "digest": f"sha256:{testing_sha}",
        }
        releases.append({
            "tag_name": "testing",
            "prerelease": True,
            "draft": False,
            "published_at": "2026-12-16T11:35:57Z",
            "assets": [latest_testing_asset, debug_asset, testing_asset],
        })

        stable_specs = [(f"v{STABLE_VER}", STABLE_VER, "2026-08-27T11:09:01Z")]
        if include_promoted:
            stable_specs.insert(0, (f"v{PROMOTED_STABLE}", PROMOTED_STABLE, "2026-12-20T00:00:00Z"))
        for tag, ver, published_at in stable_specs:
            run_path, sha = self._make_run_installer(ver)
            asset_name = f"nzbget-{ver}-bin-linux.run"
            asset_files[f"{tag}/{asset_name}"] = str(run_path)
            releases.append({
                "tag_name": tag,
                "prerelease": False,
                "draft": False,
                "published_at": published_at,
                "assets": [{
                    "name": asset_name,
                    "browser_download_url": f"https://github.com/{REPO}/releases/download/{tag}/{asset_name}",
                    "digest": f"sha256:{sha}",
                }],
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
        return (self.root / "opt/nzbget/.af-version").read_text(encoding="utf-8").strip()

    def conf_text(self) -> str:
        return (self.root / "var/lib/nzbget/nzbget.conf").read_text(encoding="utf-8")

    def downloaded_urls(self) -> list[str]:
        cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]
        return [a for cmd in cmds if cmd and cmd[0] == "curl" for a in cmd[1:] if a.endswith(".run")]

    def test_stable_behaviour_unchanged_and_update_check_disabled(self):
        res = self.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), STABLE_VER)
        self.assertRegex(self.conf_text(), r"(?m)^UpdateCheck\s*=\s*none\s*$")
        self.assertNotRegex(self.conf_text(), r"(?m)^UpdateCheck\s*=\s*stable\s*$")

        # Retained config with UpdateCheck=testing is rewritten to none on update.
        conf_path = self.root / "var/lib/nzbget/nzbget.conf"
        conf_path.write_text(
            conf_path.read_text(encoding="utf-8").replace("UpdateCheck = none", "UpdateCheck=testing"),
            encoding="utf-8",
        )
        res2 = self.run_install(AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertRegex(self.conf_text(), r"(?m)^UpdateCheck\s*=\s*none\s*$")

    def test_nightly_without_target_version_pins_versioned_testing_asset(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), TESTING_VER)
        self.assertRegex(self.conf_text(), r"(?m)^UpdateCheck\s*=\s*none\s*$")
        urls = self.downloaded_urls()
        self.assertIn(
            f"https://github.com/{REPO}/releases/download/testing/nzbget-{TESTING_VER}-bin-linux.run",
            urls,
        )
        self.assertFalse(any("latest-testing" in u for u in urls), urls)

    def test_nightly_with_target_version_resolves_testing_tag_and_digest(self):
        res = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=TESTING_VER,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), TESTING_VER)

    def test_channel_switch_and_prerelease_to_final_promotion(self):
        res = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), TESTING_VER)

        # SemVer prerelease -> final succeeds without AF_CHANNEL_SWITCH.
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

    def test_fail_closed_on_missing_digest_rotated_asset_bad_version_and_invalid_channel(self):
        bad_ch = self.run_install(AF_UPDATE_CHANNEL="testing")
        self.assertNotEqual(bad_ch.returncode, 0)

        for bad_ver in ("testing", "latest-testing", "../evil", "27.0.0-testing-20261216;id", "27.0.0-beta.1"):
            with self.subTest(bad_ver=bad_ver):
                res = self.run_install(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res.returncode, 0)

        # Requesting a rotated-out testing date fails closed.
        rotated = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="27.0.0-testing-20261201",
        )
        self.assertNotEqual(rotated.returncode, 0)
        self.assertFalse((self.root / "opt/nzbget/.af-version").exists())

        # Missing digest on testing asset must fail closed (both unpinned AND pinned, no fallback to 26.3!).
        self._build_releases(omit_testing_digest=True)
        no_digest = self.run_install(AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(no_digest.returncode, 0)
        self.assertFalse((self.root / "opt/nzbget/.af-version").exists())

        no_digest_pinned = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=TESTING_VER,
        )
        self.assertNotEqual(no_digest_pinned.returncode, 0)
        self.assertFalse((self.root / "opt/nzbget/.af-version").exists())


if __name__ == "__main__":
    unittest.main()
