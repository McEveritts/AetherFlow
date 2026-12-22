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

    def _build_releases(
        self,
        *,
        omit_nightly_digest: bool = False,
        nightly_body: str = "",
        corrupt_nightly_digest: bool = False,
    ):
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
                if corrupt_nightly_digest and tag == NIGHTLY_VER:
                    sha = "0" * 64 if sha != "0" * 64 else "1" * 64
                asset["digest"] = f"sha256:{sha}"
            release_entry = {
                "tag_name": tag,
                "name": name,
                "prerelease": prerelease,
                "draft": draft,
                "published_at": published_at,
                "assets": [asset],
            }
            if nightly_body and tag == NIGHTLY_VER:
                release_entry["body"] = nightly_body
            releases.append(release_entry)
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

        # install + AF_CHANNEL_SWITCH=1 without target also refuses downgrade.
        refused_install_switch = self.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="stable",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertNotEqual(refused_install_switch.returncode, 0)
        self.assertIn("Refusing to downgrade", refused_install_switch.stdout + refused_install_switch.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        # Catalog-withdrawal reinstall with AF_CHANNEL_SWITCH=1 allows returning to older stable.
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

    def test_nightly_large_release_json_over_128kib_passes_download_and_checksum(self):
        # Emby nightly GitHub release payloads exceed Linux MAX_ARG_STRLEN (128 KiB).
        # Pad the release body past 180 KiB so env-passing RELEASE_JSON="$EMBY_RELEASE_JSON"
        # would fail with E2BIG when af_logged execs python3 against the real logfile.
        chunk = "Emby nightly changelog entry with fixes and metadata - "
        padded_body = (chunk * ((190_000 // len(chunk)) + 1))[:190_000]
        self._build_releases(nightly_body=padded_body)

        mock_state = json.loads((self.root / "mock-github.json").read_text(encoding="utf-8"))
        nightly_release = next(r for r in mock_state["releases"] if r["tag_name"] == NIGHTLY_VER)
        self.assertGreater(
            len(json.dumps(nightly_release).encode("utf-8")),
            131_072,
            "Mocked nightly release JSON must exceed Linux MAX_ARG_STRLEN (131072 bytes)",
        )

        # Explicitly omit AF_TARGET_VERSION so installpackage-emby selects the latest nightly release.
        res = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=None,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.receipt(), NIGHTLY_VER)

        # Confirm LOGFILE pointed at a real regular file (af_logged exec'd python3).
        logfile = self.root / "var/log/aetherflow/install-emby.log"
        self.assertTrue(logfile.is_file(), "Expected install-emby.log to exist as a real logfile")

        # Confirm the .deb was downloaded and verified using the >128 KiB metadata (no /releases/tags fallback).
        cmds = [
            json.loads(line)
            for line in (self.root / "commands.jsonl").read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        expected_deb_url = f"https://github.com/{REPO}/releases/download/{NIGHTLY_VER}/emby-server-deb_{NIGHTLY_VER}_amd64.deb"
        curl_urls = [arg for cmd in cmds if cmd and cmd[0] == "curl" for arg in cmd[1:] if arg.startswith("http")]
        self.assertIn(expected_deb_url, curl_urls)
        self.assertFalse(
            any("/releases/tags/" in u for u in curl_urls),
            f"Expected checksum verification to use AF_RELEASE_JSON_FILE without tag fallback: {curl_urls}",
        )

        # Confirm temp release metadata files are cleaned up.
        scratch_dir = self.root / "tmp/aetherflow-scratch"
        self.assertEqual(list(scratch_dir.glob("af-release-json.*")), [])

        # Negative verification check: wrong digest in the >128 KiB release JSON must fail closed.
        self._build_releases(nightly_body=padded_body, corrupt_nightly_digest=True)
        bad = self.run_install(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=None,
        )
        self.assertNotEqual(bad.returncode, 0, "Mismatched sha256 digest in >128 KiB release JSON must fail closed")
        combined = bad.stdout + bad.stderr + logfile.read_text(encoding="utf-8")
        self.assertIn("SHA-256 digest mismatch", combined)
        self.assertEqual(list(scratch_dir.glob("af-release-json.*")), [])

    def _install_fresh_data_recorder(self):
        sim = (
            ': > "$AF_FIXTURE_ROOT/var/lib/emby/data/users.db" 2>/dev/null || '
            '{ mkdir -p "$AF_FIXTURE_ROOT/var/lib/emby/data"; : > "$AF_FIXTURE_ROOT/var/lib/emby/data/users.db"; }'
        )
        rec = (
            "seed_jellyfin_master_user() {\n"
            '    printf "%s %s\\n" "${AF_SEED_FRESH_DATA:-unset}" "${AF_PACKAGE_ACTION:-?}" >> "$AF_FIXTURE_ROOT/fresh.log"\n'
            f'    if [[ -e "$AF_FIXTURE_ROOT/fresh.log.fail-next" ]]; then rm -f "$AF_FIXTURE_ROOT/fresh.log.fail-next"; {sim}; return 1; fi\n'
            "}"
        )
        for rel in ("packages/common.sh", "opt/AetherFlow/packages/common.sh"):
            path = self.root / rel
            text = path.read_text(encoding="utf-8")
            self.assertEqual(text.count("seed_jellyfin_master_user() { :; }"), 1, rel)
            path.write_text(text.replace("seed_jellyfin_master_user() { :; }", rec), encoding="utf-8")

    def test_fresh_data_flag_across_lifecycle(self):
        self._install_fresh_data_recorder()
        st = {"AF_UPDATE_CHANNEL": "stable"}
        sysxml = self.root / "var/lib/emby/config/system.xml"
        usersdb = self.root / "var/lib/emby/data/users.db"

        # 1. fresh install -> 1 (kills post-system.xml detection mutation)
        res = self.fixture.run("install", **st)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue(sysxml.is_file())

        # 2. update -> 0; 3. reinstall -> 0
        res = self.fixture.run("update", **st)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        res = self.fixture.run("reinstall", **st)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # 4. only users.db present (system.xml absent) -> 0 (kills && -> || mutation)
        sysxml.unlink()
        usersdb.parent.mkdir(parents=True, exist_ok=True)
        usersdb.write_text("", encoding="utf-8")
        res = self.fixture.run("update", **st)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # 5. remove keeps data -> reinstall-after-remove -> 0
        res = self.fixture.run("remove", **st)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue(sysxml.is_file())
        res = self.fixture.run("install", **st)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # 6. purge removes data -> install after purge -> 1
        res = self.fixture.run("remove", DELETE_DATA="true", **st)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse((self.root / "var/lib/emby").exists())
        res = self.fixture.run("install", **st)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        flags = [line.split()[0] for line in (self.root / "fresh.log").read_text(encoding="utf-8").splitlines()]
        self.assertEqual(flags, ["1", "0", "0", "0", "0", "1"])

    def test_refused_fresh_install_rolls_back_so_retry_is_fresh(self):
        self._install_fresh_data_recorder()
        st = {"AF_UPDATE_CHANNEL": "stable"}
        (self.root / "fresh.log.fail-next").write_text("", encoding="utf-8")

        res1 = self.fixture.run("install", **st)
        self.assertNotEqual(res1.returncode, 0)
        self.assertFalse((self.root / "var/lib/emby/config/system.xml").exists())
        self.assertFalse((self.root / "var/lib/emby/data/users.db").exists())

        res2 = self.fixture.run("install", **st)
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        flags = [line.split()[0] for line in (self.root / "fresh.log").read_text(encoding="utf-8").splitlines()]
        self.assertEqual(flags, ["1", "1"])


if __name__ == "__main__":
    unittest.main()
