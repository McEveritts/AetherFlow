#!/usr/bin/env python3
"""Update-channel tests for installpackage-homebox (Stable / Nightly RC)."""

import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import (  # noqa: E402
    replace_paths_once,
    stage_common_sh_into,
)
from test_homebox_installer import (  # noqa: E402
    COLD_MOCK_DRIVER,
    HOMEBOX_ACCESS_CHECKER,
    MOCK_HOMEBOX_BINARY,
    MOCK_PROC_USER_TOOL,
    SH_APT_GET_SHIM,
    SH_CHOWN_SHIM,
    SH_MOUNTPOINT_SHIM,
    SH_RUNUSER_SHIM,
    SH_SETPRIV_SHIM,
    SH_SLEEP_SHIM,
    SH_SYSTEMCTL_SHIM,
    UPDATE_PROC_NET_HELPER,
)

REPO = "sysadminsmedia/homebox"
STABLE_VER = "0.27.1"
NIGHTLY_RC_1 = "0.28.0-rc.1"
NIGHTLY_RC_2 = "0.28.0-rc.2"
PROMOTED_STABLE = "0.28.0"
CHAN_TMP_BASE = Path("/var/tmp/af-homebox-chan")


CHANNEL_CURL_MOCK = r'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys
import urllib.parse

root = Path(os.environ["TEST_ROOT"])
args = sys.argv[1:]

for idx, arg in enumerate(args):
    if arg in ("-K", "--config") and idx + 1 < len(args) and args[idx + 1] == "-":
        sys.stdin.read()

url = ""
out_path = None
write_out = ""
unix_sock = ""
method = "GET"
i = 0
while i < len(args):
    a = args[i]
    if a in ("-o", "--output") and i + 1 < len(args):
        out_path = args[i + 1]
        i += 2
        continue
    if a in ("-w", "--write-out") and i + 1 < len(args):
        write_out = args[i + 1]
        i += 2
        continue
    if a in ("-X", "--request") and i + 1 < len(args):
        method = args[i + 1]
        i += 2
        continue
    if a == "--unix-socket" and i + 1 < len(args):
        unix_sock = args[i + 1]
        i += 2
        continue
    if a in (
        "--data-binary", "-H", "--header", "--connect-timeout", "--max-time",
        "--retry", "--proto", "--proto-redir", "--noproxy", "--max-filesize",
        "-K", "--config",
    ) and i + 1 < len(args):
        i += 2
        continue
    if a.startswith(("http://", "https://")):
        url = a
    i += 1

with (root / "sh-commands.log").open("a", encoding="utf-8") as fh:
    fh.write(f"curl\t{method}\t{url}\t{unix_sock or 'tcp'}\n")

# Real Unix-socket seeding against the mock HomeBox server
if unix_sock:
    os.execv("/usr/bin/curl", ["/usr/bin/curl", *args])

# Live TCP /api/v1/status probe
if "/api/v1/status" in url and ("127.0.0.1" in url or "[::1]" in url):
    if not (root / ".svc-af-homebox.running").is_file():
        sys.exit(7)
    allow_reg = False
    env_file = root / "etc/homebox/homebox.env"
    if env_file.is_file():
        for line in env_file.read_text(encoding="utf-8", errors="replace").splitlines():
            s = line.strip()
            if s.startswith("HBOX_OPTIONS_ALLOW_REGISTRATION="):
                val = s.split("=", 1)[1].strip().strip('"\'')
                if val in ("1", "t", "T", "TRUE", "true", "True"):
                    allow_reg = True
    body = json.dumps({
        "health": True,
        "title": "Homebox",
        "allowRegistration": allow_reg,
        "build": {"version": "mock"},
    })
    if out_path and out_path != "/dev/null":
        Path(out_path).parent.mkdir(parents=True, exist_ok=True)
        Path(out_path).write_text(body, encoding="utf-8")
    elif out_path != "/dev/null":
        sys.stdout.write(body)
    if write_out == "%{http_code}":
        sys.stdout.write("200")
    sys.exit(0)

state = json.loads((root / "mock-github.json").read_text(encoding="utf-8"))
repo = state["repo"]

# Redirect lookup for github_latest_tag (stable)
if write_out and "%{url_effective}" in write_out:
    if url == f"https://github.com/{repo}/releases/latest":
        sys.stdout.write(f"https://github.com/{repo}/releases/tag/{state['latest_tag']}")
        sys.exit(0)
    sys.exit(22)

# GitHub Releases API
api_prefix = f"https://api.github.com/repos/{repo}/releases"
if url.startswith(api_prefix):
    if state.get("api_fail"):
        sys.exit(22)
    parsed = urllib.parse.urlsplit(url)
    path = parsed.path
    qs = urllib.parse.parse_qs(parsed.query)
    if path.endswith("/releases/latest"):
        rel = next((r for r in state["releases"] if r["tag_name"] == state["latest_tag"]), None)
        if rel is None:
            sys.exit(22)
        payload = json.dumps(rel)
    elif "/releases/tags/" in path:
        req_tag = urllib.parse.unquote(path.split("/releases/tags/", 1)[1])
        rel = next((r for r in state["releases"] if r["tag_name"] == req_tag), None)
        if rel is None:
            sys.exit(22)
        rel = dict(rel)
        for k, v in (state.get("tag_payload_overrides", {}).get(req_tag) or {}).items():
            if v == "__DELETE__":
                rel.pop(k, None)
            else:
                rel[k] = v
        payload = json.dumps(rel)
    else:
        page = int((qs.get("page") or ["1"])[0])
        payload = json.dumps(state["releases"] if page == 1 else [])
    if out_path and out_path != "/dev/null":
        Path(out_path).parent.mkdir(parents=True, exist_ok=True)
        Path(out_path).write_text(payload, encoding="utf-8")
    else:
        sys.stdout.write(payload)
    sys.exit(0)

# GitHub Release asset download (.tar.gz or checksums.txt)
dl_prefix = f"https://github.com/{repo}/releases/download/"
if url.startswith(dl_prefix):
    rel_part = url.split("/releases/download/", 1)[1]
    tag, _, asset_name = rel_part.partition("/")
    file_path = state.get("asset_files", {}).get(f"{tag}/{asset_name}")
    if not file_path or not Path(file_path).is_file():
        sys.exit(22)
    data = Path(file_path).read_bytes()
    if out_path and out_path != "/dev/null":
        Path(out_path).parent.mkdir(parents=True, exist_ok=True)
        Path(out_path).write_bytes(data)
    else:
        sys.stdout.buffer.write(data)
    sys.exit(0)

sys.exit(22)
'''


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class HomeBoxUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        CHAN_TMP_BASE.mkdir(parents=True, exist_ok=True)
        self.root = Path(tempfile.mkdtemp(prefix="hb-chan-", dir=str(CHAN_TMP_BASE)))
        self.mock_bin = self.root / "mock-bin"
        self.mock_bin.mkdir(parents=True)
        for sub in (
            "opt",
            "run",
            "var/lib/aetherflow",
            "var/log/aetherflow",
            "var/backups",
            "var/tmp",
            "var/tmp/aetherflow-scratch",
            "etc/systemd/system",
            "etc/Swizzin",
            "install",
            "artifacts",
        ):
            (self.root / sub).mkdir(parents=True, exist_ok=True)
        (self.root / "var/tmp/aetherflow-scratch").chmod(0o700)
        # The installers run apt-get early when the (root-mapped) system CA bundle is missing.
        ca_bundle = self.root / "etc/ssl/certs/ca-certificates.crt"
        ca_bundle.parent.mkdir(parents=True, exist_ok=True)
        ca_bundle.write_text("# test CA bundle placeholder\n", encoding="utf-8")

        self.packages_dir = self.root / "packages"
        stage_common_sh_into(self.packages_dir, ROOT)

        self.replacements = {
            "/var/log/aetherflow/install-": f"{self.root}/var/log/aetherflow/install-",
            "/var/log/aetherflow/install.log": f"{self.root}/var/log/aetherflow/install.log",
            "/var/log/aetherflow/remove-": f"{self.root}/var/log/aetherflow/remove-",
            "/etc/systemd/system/": f"{self.root}/etc/systemd/system/",
            "/run/af-homebox-seed": f"{self.root}/run/af-homebox-seed",
            "/opt/": f"{self.root}/opt/",
            "/var/": f"{self.root}/var/",
            "/etc/": f"{self.root}/etc/",
            "/home/": f"{self.root}/home/",
            "/install": f"{self.root}/install",
            "/usr/local/bin/af-certbot-sync": f"{self.root}/usr/local/bin/af-certbot-sync",
        }
        for sh_file in [self.packages_dir / "common.sh", *(self.packages_dir / "lib").glob("*.sh")]:
            src = sh_file.read_text(encoding="utf-8")
            sh_file.write_text(replace_paths_once(src, self.replacements), encoding="utf-8")

        common_path = self.packages_dir / "common.sh"
        common_src = common_path.read_text(encoding="utf-8")
        common_src += (
            f'\nexport PATH="{self.mock_bin}:$PATH"\n'
            'require_root() { :; }\n'
        )
        common_path.write_text(common_src, encoding="utf-8")

        install_dir = self.packages_dir / "package/install"
        install_dir.mkdir(parents=True, exist_ok=True)
        self.installer = install_dir / "installpackage-homebox"
        self.installer.write_text(
            replace_paths_once(
                (ROOT / "packages/package/install/installpackage-homebox").read_text(encoding="utf-8"),
                self.replacements,
            ),
            encoding="utf-8",
        )
        self.installer.chmod(0o755)

        checker = self.mock_bin / "_check_homebox_access.py"
        checker.write_text(
            HOMEBOX_ACCESS_CHECKER.replace("__TEST_ROOT__", str(self.root)),
            encoding="utf-8",
        )
        checker.chmod(0o755)

        proc_helper = self.mock_bin / "_update_proc_net.py"
        proc_helper.write_text(
            UPDATE_PROC_NET_HELPER.replace("__TEST_ROOT__", str(self.root)),
            encoding="utf-8",
        )
        proc_helper.chmod(0o755)
        subprocess.run([str(proc_helper), "stop"], check=True)

        proc_user = self.mock_bin / "_mock_proc_user.py"
        proc_user.write_text(
            MOCK_PROC_USER_TOOL.replace("__TEST_ROOT__", str(self.root)),
            encoding="utf-8",
        )
        proc_user.chmod(0o755)
        for cmd in ("pgrep", "pkill"):
            (self.mock_bin / cmd).symlink_to(proc_user)

        for name, body in (
            ("sleep", SH_SLEEP_SHIM),
            ("mountpoint", SH_MOUNTPOINT_SHIM),
            ("apt-get", SH_APT_GET_SHIM),
            ("chown", SH_CHOWN_SHIM),
            ("runuser", SH_RUNUSER_SHIM),
            ("setpriv", SH_SETPRIV_SHIM),
            ("systemctl", SH_SYSTEMCTL_SHIM),
        ):
            shim = self.mock_bin / name
            shim.write_text(
                body.replace("__TEST_ROOT__", str(self.root)).replace("__MOCK_BIN__", str(self.mock_bin)),
                encoding="utf-8",
            )
            shim.chmod(0o755)

        curl_shim = self.mock_bin / "curl"
        curl_shim.write_text(CHANNEL_CURL_MOCK, encoding="utf-8")
        curl_shim.chmod(0o755)

        cold_src = (
            COLD_MOCK_DRIVER
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__HELPERS_DIR__", str(ROOT / "tests"))
        )
        cold_driver = self.mock_bin / "_cold_mock.py"
        cold_driver.write_text(cold_src, encoding="utf-8")
        cold_driver.chmod(0o755)
        for cmd in ("dpkg", "getent", "groupdel", "id", "useradd", "userdel"):
            (self.mock_bin / cmd).symlink_to(cold_driver)

        self._build_releases()

    def _find_root_processes(self) -> list[int]:
        root_bytes = str(self.root).encode("utf-8")
        self_pid = os.getpid()
        survivors = []
        for entry in Path("/proc").iterdir():
            if not entry.name.isdigit():
                continue
            pid = int(entry.name)
            if pid <= 1 or pid == self_pid:
                continue
            try:
                cmdline = (entry / "cmdline").read_bytes()
            except OSError:
                continue
            if root_bytes in cmdline:
                survivors.append(pid)
        return survivors

    def tearDown(self):
        survivors = self._find_root_processes()
        for pid in survivors:
            try:
                if str(self.root).encode("utf-8") in Path(f"/proc/{pid}/cmdline").read_bytes():
                    os.kill(pid, signal.SIGTERM)
            except OSError:
                pass
        if survivors:
            time.sleep(0.2)
            for pid in self._find_root_processes():
                try:
                    if str(self.root).encode("utf-8") in Path(f"/proc/{pid}/cmdline").read_bytes():
                        os.kill(pid, signal.SIGKILL)
                except OSError:
                    pass
        shutil.rmtree(self.root, ignore_errors=True)
        if survivors:
            self.fail(f"Leaked mock processes survived for test root: {survivors}")

    def _make_homebox_tar(self, ver: str, *, corrupt: bool = False) -> tuple[Path, str]:
        tag_dir = self.root / "artifacts" / f"v{ver}"
        tag_dir.mkdir(parents=True, exist_ok=True)
        asset_name = "homebox_Linux_x86_64.tar.gz"
        tar_path = tag_dir / asset_name
        binary_text = (
            MOCK_HOMEBOX_BINARY
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__VERSION__", ver)
            .replace("__ARCH__", "x86_64")
        )
        binary_bytes = binary_text.encode("utf-8")
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as tf:
            info = tarfile.TarInfo(name="homebox")
            info.size = len(binary_bytes)
            info.mode = 0o755
            tf.addfile(info, io.BytesIO(binary_bytes))
        good_bytes = buf.getvalue()
        good_sha = hashlib.sha256(good_bytes).hexdigest()
        tar_path.write_bytes(b"corrupted-tarball-bytes" if corrupt else good_bytes)
        return tar_path, good_sha

    def _build_releases(
        self,
        *,
        latest_tag: str = f"v{STABLE_VER}",
        include_promoted: bool = False,
        omit_nightly_digest: bool = False,
        include_nightly_checksums: bool = True,
        disagree_nightly_checksums: bool = False,
        corrupt_nightly_asset: bool = False,
        empty_assets_tag: str | None = None,
        api_fail: bool = False,
    ):
        releases = []
        asset_files = {}
        # Include large metadata (>220 KiB) on nightly RC releases to guarantee E2BIG safety.
        large_notes = "Release notes " + ("changelog entry line\n" * 12000)

        specs = [
            (f"v{NIGHTLY_RC_2}", True, False, "2026-12-16T12:00:00Z", not omit_nightly_digest, include_nightly_checksums, disagree_nightly_checksums, corrupt_nightly_asset),
            (f"v{NIGHTLY_RC_1}", True, False, "2026-12-10T12:00:00Z", not omit_nightly_digest, include_nightly_checksums, disagree_nightly_checksums, corrupt_nightly_asset),
            (f"v{STABLE_VER}", False, False, "2026-10-23T18:27:49Z", True, True, False, False),
            ("v0.29.0-beta.1", True, False, "2026-12-18T00:00:00Z", True, True, False, False),  # excluded by tag_pattern
            ("v0.29.0-rc.1", True, True, "2026-12-19T00:00:00Z", True, True, False, False),    # draft: excluded
        ]
        if include_promoted:
            specs.insert(0, (f"v{PROMOTED_STABLE}", False, False, "2026-12-20T00:00:00Z", True, True, False, False))
        if empty_assets_tag:
            specs.insert(0, (empty_assets_tag, True, False, "2026-12-21T00:00:00Z", False, False, False, False))

        for tag, prerelease, draft, pub, inc_digest, inc_chk, disagree_chk, corrupt in specs:
            if empty_assets_tag and tag == empty_assets_tag:
                releases.append({
                    "tag_name": tag,
                    "prerelease": prerelease,
                    "draft": draft,
                    "published_at": pub,
                    "body": "empty-assets release",
                    "assets": [],
                })
                continue
            ver = tag.lstrip("v")
            tar_path, sha = self._make_homebox_tar(ver, corrupt=corrupt)
            asset_name = "homebox_Linux_x86_64.tar.gz"
            asset_files[f"{tag}/{asset_name}"] = str(tar_path)
            asset = {
                "name": asset_name,
                "browser_download_url": f"https://github.com/{REPO}/releases/download/{tag}/{asset_name}",
            }
            if inc_digest:
                asset["digest"] = f"sha256:{sha}"
            rel_assets = [asset]
            if inc_chk:
                chk_sha = ("f" * 64) if disagree_chk else sha
                chk_path = self.root / "artifacts" / tag / "checksums.txt"
                chk_path.write_text(f"{chk_sha}  {asset_name}\n", encoding="utf-8")
                asset_files[f"{tag}/checksums.txt"] = str(chk_path)
                rel_assets.append({
                    "name": "checksums.txt",
                    "browser_download_url": f"https://github.com/{REPO}/releases/download/{tag}/checksums.txt",
                    "digest": "sha256:" + hashlib.sha256(chk_path.read_bytes()).hexdigest(),
                })
            releases.append({
                "tag_name": tag,
                "prerelease": prerelease,
                "draft": draft,
                "published_at": pub,
                "body": large_notes if prerelease else "stable release notes",
                "assets": rel_assets,
            })

        (self.root / "mock-github.json").write_text(
            json.dumps({
                "repo": REPO,
                "latest_tag": latest_tag,
                "api_fail": api_fail,
                "releases": releases,
                "asset_files": asset_files,
            }),
            encoding="utf-8",
        )

    def _run_install(self, extra_env=None):
        env = {
            "PATH": f"{self.mock_bin}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "HOME": str(self.root),
            "LANG": "C.UTF-8",
            "LC_ALL": "C",
            "TMPDIR": str(self.root / "var/tmp"),
            "TEST_ROOT": str(self.root),
            "TEST_ARCH": "amd64",
            "LOCK_DIR": str(self.root / "install"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/aetherflow-scratch"),
            "AF_CERTBOT_SYNC_BIN": "/bin/true",
            "AF_SKIP_HOST_DOMAIN_ENV": "1",
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AF_PROC_ROOT": str(self.root / "proc"),
            "AF_READINESS_ATTEMPTS": "2",
            "AF_PACKAGE_ACTION": "install",
            "MASTER_USER": "alice",
            "AF_CONFIG_PASS": "StrongPass123!",
        }
        if extra_env:
            env.update(extra_env)
        res = subprocess.run(
            ["bash", str(self.installer)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )
        stderr_lower = res.stderr.lower()
        for forbidden in (
            "value too great",
            "unbound variable",
            "syntax error",
            "command not found",
            "bad substitution",
            "integer expression expected",
            "ambiguous redirect",
            "argument list too long",
        ):
            self.assertNotIn(forbidden, stderr_lower, f"Bash error ({forbidden!r}) in stderr:\n{res.stderr}")
        return res

    def _receipt(self) -> str:
        return (self.root / "opt/homebox/.af-version").read_text(encoding="utf-8").strip()

    def _sh_commands(self) -> list[tuple[str, str]]:
        log = self.root / "sh-commands.log"
        if not log.exists():
            return []
        out = []
        for line in log.read_text(encoding="utf-8").splitlines():
            parts = line.split("\t", 1)
            out.append((parts[0], parts[1] if len(parts) > 1 else ""))
        return out

    def _assert_no_host_changes(self):
        cmds = self._sh_commands()
        mutating = [c for c in cmds if c[0] in ("apt-get", "systemctl", "chown")]
        self.assertEqual(mutating, [], f"Expected zero host mutations, saw: {mutating}")
        self.assertFalse((self.root / "opt/homebox").exists())
        self.assertFalse((self.root / "etc/homebox").exists())
        self.assertFalse((self.root / "var/lib/homebox").exists())
        self.assertFalse((self.root / "install/.homebox.lock").exists())

    def _assert_no_apt_or_service_mutation(self):
        cmds = self._sh_commands()
        apt_calls = [c for c in cmds if c[0] == "apt-get"]
        self.assertEqual(apt_calls, [], f"Expected no apt-get calls on early refusal, got: {apt_calls}")
        readonly_systemctl_ops = {"show", "show-environment", "is-active", "is-enabled", "list-unit-files"}
        mutating_systemctl = [
            c for c in cmds
            if c[0] == "systemctl" and (not c[1].split() or c[1].split()[0] not in readonly_systemctl_ops)
        ]
        self.assertEqual(
            mutating_systemctl,
            [],
            f"Expected no mutating systemctl calls on early refusal, got: {mutating_systemctl}",
        )
        chown_calls = [c for c in cmds if c[0] == "chown"]
        self.assertEqual(chown_calls, [], f"Expected no chown calls on early refusal, got: {chown_calls}")
        downloads = [c for c in cmds if c[0] == "curl" and "/releases/download/" in c[1]]
        self.assertEqual(downloads, [], f"Expected no asset downloads on early refusal, got: {downloads}")
        scratch = self.root / "var/tmp/aetherflow-scratch"
        self.assertEqual(sorted(p.name for p in scratch.iterdir()), [], "Scratch dir leaked on early refusal")

    def _state(self) -> dict:
        return json.loads((self.root / "mock-github.json").read_text(encoding="utf-8"))

    def _save(self, state: dict):
        (self.root / "mock-github.json").write_text(json.dumps(state), encoding="utf-8")

    def _release(self, state: dict, tag: str) -> dict:
        return next(r for r in state["releases"] if r["tag_name"] == tag)

    def _pinned_rc1(self):
        return self._run_install({"AF_UPDATE_CHANNEL": "nightly", "AF_TARGET_VERSION": NIGHTLY_RC_1})

    def _assert_refused_without_install(self, res, needle: str | None = None):
        out = res.stdout + "\n" + res.stderr
        self.assertNotEqual(res.returncode, 0, out[-3000:])
        if needle:
            self.assertIn(needle, out)
        self.assertFalse((self.root / "opt/homebox/.af-version").exists())
        self.assertFalse((self.root / "install/.homebox.lock").exists())

    def test_missing_ca_bundle_installs_prereqs_before_release_lookup(self):
        """MIN-2: without the system CA bundle, apt-get runs before the HTTPS release lookups."""
        (self.root / "etc/ssl/certs/ca-certificates.crt").unlink()
        r = self._run_install({"AF_UPDATE_CHANNEL": "stable"})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        cmds = self._sh_commands()
        first_apt = next(i for i, c in enumerate(cmds) if c[0] == "apt-get")
        first_curl = next(i for i, c in enumerate(cmds) if c[0] == "curl")
        self.assertLess(first_apt, first_curl, cmds)
        self.assertEqual(len([c for c in cmds if c[0] == "apt-get"]), 2, cmds)

    def test_stable_stays_stable_and_rejects_rc_target_version(self):
        # Stable refuses an RC AF_TARGET_VERSION and malformed/non-X.Y.Z targets before any host change.
        bad_stable_versions = (
            NIGHTLY_RC_1,
            "0.27",
            "0.27.1.1",
            "0.27.1-hotfix",
            "../evil",
            "0.27..1",
            "latest",
            "0.27.1;id",
            "v0.27.1/foo",
            " 0.27.1",
            "0.27.1\n[PROGRESS:100] HomeBox installed",
        )
        for bad_ver in bad_stable_versions:
            with self.subTest(bad_ver=bad_ver):
                (self.root / "sh-commands.log").unlink(missing_ok=True)
                bad_res = self._run_install({"AF_UPDATE_CHANNEL": "stable", "AF_TARGET_VERSION": bad_ver})
                out = bad_res.stdout + "\n" + bad_res.stderr
                self.assertNotEqual(bad_res.returncode, 0, f"Expected rejection for {bad_ver!r}")
                self.assertIn("Invalid AF_TARGET_VERSION", out)
                if "\n" in bad_ver:
                    for line in out.splitlines():
                        self.assertFalse(
                            line.startswith("[PROGRESS:100]"),
                            f"Control characters leaked unescaped into output:\n{out}",
                        )
                self._assert_no_host_changes()

        # Default (unset AF_UPDATE_CHANNEL) installs Stable, ignoring higher RC prereleases.
        res = self._run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self._receipt(), STABLE_VER)
        self.assertTrue((self.root / "install/.homebox.lock").is_file())
        self.assertTrue((self.root / ".svc-af-homebox.running").is_file())

    def test_nightly_resolves_highest_rc_and_prefers_newer_stable_when_promoted(self):
        # Nightly without AF_TARGET_VERSION picks highest matching RC (v0.28.0-rc.2),
        # skipping drafts (v0.29.0-rc.1) and non-RC tags (v0.29.0-beta.1), even with >220 KiB JSON.
        res = self._run_install({"AF_UPDATE_CHANNEL": "nightly"})
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)
        self.assertTrue((self.root / "install/.homebox.lock").is_file())
        self.assertTrue((self.root / ".svc-af-homebox.running").is_file())

        # Once v0.28.0 stable ships, nightly prefers v0.28.0 over v0.28.0-rc.2 (SemVer precedence).
        self._build_releases(latest_tag=f"v{PROMOTED_STABLE}", include_promoted=True)
        res2 = self._run_install({"AF_PACKAGE_ACTION": "update", "AF_UPDATE_CHANNEL": "nightly"})
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(self._receipt(), PROMOTED_STABLE)

    def test_nightly_target_version_validation_good_and_bad(self):
        bad_versions = (
            "../evil",
            "0.28.0-beta.1",
            "0.28.0-alpha.1",
            "latest",
            "0.28.0-rc.1;id",
            "0.28.0-rc.",
            "0.28.0-rc.1\n[PROGRESS:100] HomeBox installed",
            "v0.28.0-rc.1/foo",
            " 0.28.0-rc.1",
        )
        for bad_ver in bad_versions:
            with self.subTest(bad_ver=bad_ver):
                (self.root / "sh-commands.log").unlink(missing_ok=True)
                res = self._run_install({
                    "AF_UPDATE_CHANNEL": "nightly",
                    "AF_VERSION_SCHEME": "semver",
                    "AF_TARGET_VERSION": bad_ver,
                })
                out = res.stdout + "\n" + res.stderr
                self.assertNotEqual(res.returncode, 0, f"Expected rejection for {bad_ver!r}")
                self.assertIn("Invalid AF_TARGET_VERSION", out)
                if "\n" in bad_ver:
                    for line in out.splitlines():
                        self.assertFalse(
                            line.startswith("[PROGRESS:100]"),
                            f"Control characters leaked unescaped into output:\n{out}",
                        )
                self._assert_no_host_changes()

        # Exact pinned RC (with leading v) installs that exact pre-release.
        res_ok = self._run_install({
            "AF_UPDATE_CHANNEL": "nightly",
            "AF_VERSION_SCHEME": "semver",
            "AF_TARGET_VERSION": f"v{NIGHTLY_RC_1}",
        })
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_1)

    def test_nightly_missing_digest_disagreement_and_empty_assets_refused(self):
        # 1. Pre-release without asset digest AND without checksums.txt -> refused (discovery & pinned).
        self._build_releases(omit_nightly_digest=True, include_nightly_checksums=False)
        for label, extra in (
            ("discovery-no-digest-no-chk", {"AF_UPDATE_CHANNEL": "nightly"}),
            ("pinned-no-digest-no-chk", {"AF_UPDATE_CHANNEL": "nightly", "AF_TARGET_VERSION": NIGHTLY_RC_2}),
        ):
            with self.subTest(case=label):
                res = self._run_install(extra)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("missing GitHub release asset SHA-256 digest", res.stdout + "\n" + res.stderr)
                self.assertFalse((self.root / "opt/homebox/.af-version").exists())
                self.assertFalse((self.root / "install/.homebox.lock").exists())

        # 2. Pre-release without asset digest EVEN WHEN checksums.txt is present -> refused on Nightly!
        self._build_releases(omit_nightly_digest=True, include_nightly_checksums=True)
        for label, extra in (
            ("discovery-no-digest-with-chk", {"AF_UPDATE_CHANNEL": "nightly"}),
            ("pinned-no-digest-with-chk", {"AF_UPDATE_CHANNEL": "nightly", "AF_TARGET_VERSION": NIGHTLY_RC_2}),
        ):
            with self.subTest(case=label):
                res = self._run_install(extra)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("missing GitHub release asset SHA-256 digest", res.stdout + "\n" + res.stderr)
                self.assertFalse((self.root / "opt/homebox/.af-version").exists())
                self.assertFalse((self.root / "install/.homebox.lock").exists())

        # 3. Pre-release where asset digest disagrees with checksums.txt -> refused.
        self._build_releases(omit_nightly_digest=False, include_nightly_checksums=True, disagree_nightly_checksums=True)
        res_disagree = self._run_install({"AF_UPDATE_CHANNEL": "nightly"})
        self.assertNotEqual(res_disagree.returncode, 0)
        self.assertIn("SHA-256 mismatch between checksums.txt and GitHub release asset digest", res_disagree.stdout + "\n" + res_disagree.stderr)
        self.assertFalse((self.root / "opt/homebox/.af-version").exists())

        # 4. Pre-release with 0 assets (like historical v0.22.0-rc.1) -> refused with specific reason.
        self._build_releases(empty_assets_tag="v0.29.0-rc.1")
        res_empty = self._run_install({"AF_UPDATE_CHANNEL": "nightly"})
        self.assertNotEqual(res_empty.returncode, 0)
        self.assertIn("is missing asset homebox_Linux_x86_64.tar.gz", res_empty.stdout + "\n" + res_empty.stderr)
        self.assertFalse((self.root / "opt/homebox/.af-version").exists())

        # 5. Pre-release with valid asset digest and no checksums.txt (404) -> succeeds!
        self._build_releases(omit_nightly_digest=False, include_nightly_checksums=False)
        res_api_only = self._run_install({"AF_UPDATE_CHANNEL": "nightly"})
        self.assertEqual(res_api_only.returncode, 0, res_api_only.stdout + res_api_only.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)

    def test_nightly_corrupt_asset_refused(self):
        self._build_releases(corrupt_nightly_asset=True)
        res = self._run_install({"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"})
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("Verified download failed", res.stdout + "\n" + res.stderr)
        self.assertFalse((self.root / "opt/homebox/.af-version").exists())
        self.assertFalse((self.root / "install/.homebox.lock").exists())

    def test_receipt_semver_ordering_promotion_and_downgrade_refusal(self):
        # 1. Start on Stable 0.27.1.
        r1 = self._run_install({"AF_UPDATE_CHANNEL": "stable"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual(self._receipt(), STABLE_VER)

        # 2. Stable 0.27.1 -> Nightly 0.28.0-rc.1 allowed.
        r2 = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "nightly",
            "AF_TARGET_VERSION": NIGHTLY_RC_1,
        })
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_1)

        # 3. Nightly 0.28.0-rc.1 -> Nightly 0.28.0-rc.2 allowed.
        r3 = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "nightly",
        })
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)

        # 4. Nightly downgrade 0.28.0-rc.2 -> 0.28.0-rc.1 refused BEFORE stopping service.
        (self.root / "sh-commands.log").unlink(missing_ok=True)
        r4 = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "nightly",
            "AF_TARGET_VERSION": NIGHTLY_RC_1,
        })
        self.assertNotEqual(r4.returncode, 0)
        self.assertIn("downgrade", (r4.stdout + "\n" + r4.stderr).lower())
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)
        stops = [c for c in self._sh_commands() if c[0] == "systemctl" and "stop" in c[1].split()]
        self.assertEqual(stops, [], "Service must not be stopped on nightly downgrade refusal")

        # 5. Nightly 0.28.0-rc.2 -> older Stable 0.27.1 refused without AF_CHANNEL_SWITCH=1.
        (self.root / "sh-commands.log").unlink(missing_ok=True)
        r5 = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "stable",
        })
        self.assertNotEqual(r5.returncode, 0)
        self.assertIn("downgrade", (r5.stdout + "\n" + r5.stderr).lower())
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)
        stops = [c for c in self._sh_commands() if c[0] == "systemctl" and "stop" in c[1].split()]
        self.assertEqual(stops, [], "Service must not be stopped when returning to older stable")

        # 6. Nightly 0.28.0-rc.2 -> newer Stable 0.28.0 allowed WITHOUT AF_CHANNEL_SWITCH (and without caller AF_VERSION_SCHEME).
        self._build_releases(latest_tag=f"v{PROMOTED_STABLE}", include_promoted=True)
        r6 = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "stable",
        })
        self.assertEqual(r6.returncode, 0, r6.stdout + r6.stderr)
        self.assertEqual(self._receipt(), PROMOTED_STABLE)

        # 7. Stable 0.28.0 -> older RC 0.28.0-rc.2 refused without AF_CHANNEL_SWITCH=1.
        (self.root / "sh-commands.log").unlink(missing_ok=True)
        r7 = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "nightly",
            "AF_TARGET_VERSION": NIGHTLY_RC_2,
        })
        self.assertNotEqual(r7.returncode, 0)
        self.assertIn("downgrade", (r7.stdout + "\n" + r7.stderr).lower())
        self.assertEqual(self._receipt(), PROMOTED_STABLE)
        stops = [c for c in self._sh_commands() if c[0] == "systemctl" and "stop" in c[1].split()]
        self.assertEqual(stops, [], "Service must not be stopped when downgrading stable to RC")

        # 8a. Channel-switch update with AF_CHANNEL_SWITCH=1 MUST still refuse a SemVer downgrade
        #     (0.28.0 -> older Stable 0.27.1) before apt-get or stopping the service.
        self._build_releases(latest_tag=f"v{STABLE_VER}", include_promoted=False)
        (self.root / "sh-commands.log").unlink(missing_ok=True)
        r8_refuse = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "stable",
            "AF_VERSION_SCHEME": "semver",
            "AF_CHANNEL_SWITCH": "1",
        })
        out_r8 = r8_refuse.stdout + "\n" + r8_refuse.stderr
        self.assertNotEqual(r8_refuse.returncode, 0)
        self.assertIn("Refusing to downgrade", out_r8)
        self.assertIn(
            f"Refusing channel-switch downgrade to {STABLE_VER}: HomeBox SQLite migrations are forward-only.",
            out_r8,
        )
        self.assertEqual(self._receipt(), PROMOTED_STABLE)
        self._assert_no_apt_or_service_mutation()

        # 8b. Catalog-withdrawal Reinstall (action=reinstall, stable, AF_CHANNEL_SWITCH=1, no target,
        #     AF_VERSION_SCHEME unset) is the sole exception allowing moving back to older Stable 0.27.1.
        r8 = self._run_install({
            "AF_PACKAGE_ACTION": "reinstall",
            "AF_UPDATE_CHANNEL": "stable",
            "AF_CHANNEL_SWITCH": "1",
        })
        self.assertEqual(r8.returncode, 0, r8.stdout + r8.stderr)
        self.assertEqual(self._receipt(), STABLE_VER)

    def test_channel_switch_update_nightly_to_newer_stable_allowed(self):
        """Case 1a: update-check-gated Nightly -> strictly newer Stable with AF_CHANNEL_SWITCH=1 succeeds."""
        r_n = self._run_install({"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"})
        self.assertEqual(r_n.returncode, 0, r_n.stdout + r_n.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)

        self._build_releases(latest_tag=f"v{PROMOTED_STABLE}", include_promoted=True)
        r_promote = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "stable",
            "AF_CHANNEL_SWITCH": "1",
            "AF_TARGET_VERSION": PROMOTED_STABLE,
            "AF_VERSION_SCHEME": "semver",
        })
        self.assertEqual(r_promote.returncode, 0, r_promote.stdout + r_promote.stderr)
        self.assertEqual(self._receipt(), PROMOTED_STABLE)

    def test_channel_switch_update_stable_to_newer_nightly_allowed(self):
        """Stable -> strictly newer Nightly update with AF_CHANNEL_SWITCH=1 succeeds."""
        r_s = self._run_install({"AF_UPDATE_CHANNEL": "stable"})
        self.assertEqual(r_s.returncode, 0, r_s.stdout + r_s.stderr)
        self.assertEqual(self._receipt(), STABLE_VER)

        r_n = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "nightly",
            "AF_CHANNEL_SWITCH": "1",
            "AF_TARGET_VERSION": NIGHTLY_RC_1,
            "AF_VERSION_SCHEME": "semver",
        })
        self.assertEqual(r_n.returncode, 0, r_n.stdout + r_n.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_1)

    def test_catalog_withdrawal_reinstall_moves_nightly_to_older_stable(self):
        """Case 1b: catalog-withdrawal Reinstall (action=reinstall, stable, AF_CHANNEL_SWITCH=1,
        no target, AF_VERSION_SCHEME unset) moves Nightly back to Stable even when Stable is older."""
        r_n = self._run_install({"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"})
        self.assertEqual(r_n.returncode, 0, r_n.stdout + r_n.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)

        r_reinstall = self._run_install({
            "AF_PACKAGE_ACTION": "reinstall",
            "AF_UPDATE_CHANNEL": "stable",
            "AF_CHANNEL_SWITCH": "1",
        })
        out = r_reinstall.stdout + "\n" + r_reinstall.stderr
        self.assertEqual(r_reinstall.returncode, 0, out)
        self.assertIn("Channel switch: accepting version transition", out)
        self.assertEqual(self._receipt(), STABLE_VER)

    def test_channel_switch_install_without_target_refuses_downgrades_before_apt(self):
        """Case 2: API install-on-installed with AF_CHANNEL_SWITCH=1 and no target must refuse
        downgrades before any host change, while still allowing same-or-newer installs."""
        # 2a) Nightly 0.28.0-rc.2 -> older Stable 0.27.1 refused before apt-get/systemctl/download.
        r_n = self._run_install({"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"})
        self.assertEqual(r_n.returncode, 0, r_n.stdout + r_n.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)
        binary_before = (self.root / "opt/homebox/homebox").read_text(encoding="utf-8")
        lock_mtime_before = (self.root / "install/.homebox.lock").stat().st_mtime_ns

        (self.root / "sh-commands.log").unlink(missing_ok=True)
        r_n2s = self._run_install({
            "AF_PACKAGE_ACTION": "install",
            "AF_UPDATE_CHANNEL": "stable",
            "AF_CHANNEL_SWITCH": "1",
            "AF_VERSION_SCHEME": "semver",
        })
        out_n2s = r_n2s.stdout + "\n" + r_n2s.stderr
        self.assertNotEqual(r_n2s.returncode, 0, "silent downgrade accepted:\n" + out_n2s[-2000:])
        self.assertIn("Refusing to downgrade", out_n2s)
        self.assertIn(
            f"Refusing channel-switch downgrade to {STABLE_VER}: HomeBox SQLite migrations are forward-only. "
            "Wait for a strictly newer Stable release, or uninstall and install on Stable "
            "(see docs/marketplace.md 'Returning to Stable immediately').",
            out_n2s,
        )
        self._assert_no_apt_or_service_mutation()
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)
        self.assertEqual((self.root / "opt/homebox/homebox").read_text(encoding="utf-8"), binary_before)
        self.assertEqual((self.root / "install/.homebox.lock").stat().st_mtime_ns, lock_mtime_before)
        self.assertTrue((self.root / ".svc-af-homebox.running").is_file())

        # 2b) Same-or-newer install with AF_CHANNEL_SWITCH=1 and no target still works.
        self._build_releases(latest_tag=f"v{PROMOTED_STABLE}", include_promoted=True)
        r_same_or_newer = self._run_install({
            "AF_PACKAGE_ACTION": "install",
            "AF_UPDATE_CHANNEL": "stable",
            "AF_CHANNEL_SWITCH": "1",
            "AF_VERSION_SCHEME": "semver",
        })
        self.assertEqual(r_same_or_newer.returncode, 0, r_same_or_newer.stdout + r_same_or_newer.stderr)
        self.assertEqual(self._receipt(), PROMOTED_STABLE)

        # 2c) Release-day overlap: Stable 0.28.0 -> Nightly 0.28.0-rc.2 refused on install+switch.
        self._build_releases(latest_tag=f"v{STABLE_VER}", include_promoted=False)
        (self.root / "sh-commands.log").unlink(missing_ok=True)
        r_s2n = self._run_install({
            "AF_PACKAGE_ACTION": "install",
            "AF_UPDATE_CHANNEL": "nightly",
            "AF_CHANNEL_SWITCH": "1",
            "AF_VERSION_SCHEME": "semver",
        })
        out_s2n = r_s2n.stdout + "\n" + r_s2n.stderr
        self.assertNotEqual(r_s2n.returncode, 0, "silent release-day downgrade accepted:\n" + out_s2n[-2000:])
        self.assertIn("Refusing to downgrade", out_s2n)
        self.assertIn(
            f"Refusing channel-switch downgrade to {NIGHTLY_RC_2}: HomeBox SQLite migrations are forward-only. "
            "Wait for a strictly newer Stable release, or uninstall and install on Stable "
            "(see docs/marketplace.md 'Returning to Stable immediately').",
            out_s2n,
        )
        self._assert_no_apt_or_service_mutation()
        self.assertEqual(self._receipt(), PROMOTED_STABLE)

        # 2d) Reinstall + nightly + AF_CHANNEL_SWITCH=1 is NOT a catalog-withdrawal exception -> refused.
        (self.root / "sh-commands.log").unlink(missing_ok=True)
        r_reinst_n = self._run_install({
            "AF_PACKAGE_ACTION": "reinstall",
            "AF_UPDATE_CHANNEL": "nightly",
            "AF_CHANNEL_SWITCH": "1",
            "AF_VERSION_SCHEME": "semver",
        })
        out_reinst_n = r_reinst_n.stdout + "\n" + r_reinst_n.stderr
        self.assertNotEqual(r_reinst_n.returncode, 0)
        self.assertIn("Refusing to downgrade", out_reinst_n)
        self.assertIn(
            f"Refusing channel-switch downgrade to {NIGHTLY_RC_2}: HomeBox SQLite migrations are forward-only.",
            out_reinst_n,
        )
        self._assert_no_apt_or_service_mutation()
        self.assertEqual(self._receipt(), PROMOTED_STABLE)

    def test_invalid_update_channel_refused_before_any_host_change(self):
        for bad_channel in ("edge", "rc", "beta", "STABLE", "../nightly", "nightly;id"):
            with self.subTest(bad_channel=bad_channel):
                (self.root / "sh-commands.log").unlink(missing_ok=True)
                res = self._run_install({"AF_UPDATE_CHANNEL": bad_channel})
                self.assertNotEqual(res.returncode, 0, f"Expected rejection for channel {bad_channel!r}")
                self.assertIn("Invalid AF_UPDATE_CHANNEL", res.stdout + "\n" + res.stderr)
                self._assert_no_host_changes()

    def test_cover_pinned_nightly_draft_release_refused(self):
        st = self._state()
        self._release(st, f"v{NIGHTLY_RC_1}")["draft"] = True
        self._save(st)
        self._assert_refused_without_install(self._pinned_rc1(), "Refusing draft GitHub release")

    def test_cover_pinned_nightly_tag_mismatch_refused(self):
        st = self._state()
        st["tag_payload_overrides"] = {f"v{NIGHTLY_RC_1}": {"tag_name": f"v{NIGHTLY_RC_2}"}}
        self._save(st)
        self._assert_refused_without_install(self._pinned_rc1(), "GitHub release tag mismatch")

    def test_cover_pinned_nightly_foreign_asset_url_refused(self):
        asset_name = "homebox_Linux_x86_64.tar.gz"
        st = self._state()
        rel = self._release(st, f"v{NIGHTLY_RC_1}")
        for asset in rel["assets"]:
            if asset["name"] == asset_name:
                asset["browser_download_url"] = (
                    f"https://evil.example/{REPO}/releases/download/v{NIGHTLY_RC_1}/{asset_name}"
                )
        self._save(st)
        self._assert_refused_without_install(self._pinned_rc1(), "Unexpected asset download URL")

    def test_cover_pinned_nightly_api_outage_refused_even_with_checksums(self):
        st = self._state()
        st["api_fail"] = True
        self._save(st)
        self._assert_refused_without_install(self._pinned_rc1(), "missing GitHub release asset SHA-256 digest")

    def test_cover_nightly_refusal_cleans_work_dir_and_helper_tmp(self):
        self._build_releases(omit_nightly_digest=True, include_nightly_checksums=True)
        res = self._run_install({"AF_UPDATE_CHANNEL": "nightly"})
        self._assert_refused_without_install(res, "missing GitHub release asset SHA-256 digest")
        scratch = self.root / "var/tmp/aetherflow-scratch"
        self.assertEqual(sorted(p.name for p in scratch.iterdir()), [], "WORK_DIR/STAGED_TAR leaked")
        leaked = [p.name for p in (self.root / "var/tmp").iterdir() if p.name.startswith("af-gh-releases.")]
        self.assertEqual(leaked, [], "af_github_latest_release_json temp dir leaked")

    def test_cover_reinstall_keeps_nightly_and_never_silently_switches(self):
        r1 = self._pinned_rc1()
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_1)

        # Reinstall on the installed (nightly) channel with the installed version: allowed.
        r2 = self._run_install({
            "AF_PACKAGE_ACTION": "reinstall",
            "AF_UPDATE_CHANNEL": "nightly",
            "AF_TARGET_VERSION": NIGHTLY_RC_1,
        })
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_1)

        # A Reinstall that arrives as Stable without AF_CHANNEL_SWITCH must not move to 0.27.1.
        (self.root / "sh-commands.log").unlink(missing_ok=True)
        r3 = self._run_install({"AF_PACKAGE_ACTION": "reinstall", "AF_UPDATE_CHANNEL": "stable"})
        self.assertNotEqual(r3.returncode, 0)
        self.assertIn("downgrade", (r3.stdout + "\n" + r3.stderr).lower())
        self.assertEqual(self._receipt(), NIGHTLY_RC_1)
        stops = [c for c in self._sh_commands() if c[0] == "systemctl" and "stop" in c[1].split()]
        self.assertEqual(stops, [])

        # Reinstall as Stable pinned to the installed RC: refused by the Stable target regex.
        r4 = self._run_install({
            "AF_PACKAGE_ACTION": "reinstall",
            "AF_UPDATE_CHANNEL": "stable",
            "AF_TARGET_VERSION": NIGHTLY_RC_1,
        })
        self.assertNotEqual(r4.returncode, 0)
        self.assertIn("Invalid AF_TARGET_VERSION", r4.stdout + "\n" + r4.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_1)

    def test_defect_pinned_nightly_release_without_tag_name_is_accepted(self):
        asset_name = "homebox_Linux_x86_64.tar.gz"
        # Missing, null, empty, or non-string tag_name must be refused on BOTH Nightly and Stable.
        for channel, target in (("nightly", NIGHTLY_RC_1), ("stable", STABLE_VER)):
            for label, override in (
                ("missing-tag", "__DELETE__"),
                ("null-tag", None),
                ("empty-tag", ""),
                ("non-string-tag", 123),
            ):
                with self.subTest(channel=channel, case=label):
                    self._build_releases()
                    st = self._state()
                    st["tag_payload_overrides"] = {f"v{target}": {"tag_name": override}}
                    self._save(st)
                    res = self._run_install({"AF_UPDATE_CHANNEL": channel, "AF_TARGET_VERSION": target})
                    self._assert_refused_without_install(res, "GitHub release tag mismatch")

            # Missing or empty browser_download_url on the arch asset must also be refused on BOTH channels.
            for label, url_val in (("missing-url", "__DELETE__"), ("empty-url", ""), ("null-url", None)):
                with self.subTest(channel=channel, case=label):
                    self._build_releases()
                    st = self._state()
                    rel = self._release(st, f"v{target}")
                    for asset in rel["assets"]:
                        if asset["name"] == asset_name:
                            if url_val == "__DELETE__":
                                asset.pop("browser_download_url", None)
                            else:
                                asset["browser_download_url"] = url_val
                    self._save(st)
                    res = self._run_install({"AF_UPDATE_CHANNEL": channel, "AF_TARGET_VERSION": target})
                    self._assert_refused_without_install(res, "Unexpected asset download URL")

    def test_defect_if_context_disables_errexit_inside_helper(self):
        # 1. Verify installpackage-homebox calls af_github_latest_release_json as a plain
        #    statement with TMPDIR="$WORK_DIR" (never inside if/!/&&/|| which disables set -e).
        installer_src = (ROOT / "packages/package/install/installpackage-homebox").read_text(encoding="utf-8")
        helper_lines = [
            line.strip()
            for line in installer_src.splitlines()
            if "af_github_latest_release_json" in line and not line.lstrip().startswith("#")
        ]
        self.assertEqual(len(helper_lines), 1, f"Unexpected helper call count: {helper_lines}")
        call_line = helper_lines[0]
        self.assertTrue(
            call_line.startswith('TMPDIR="$WORK_DIR" af_github_latest_release_json '),
            f"Expected plain statement with TMPDIR=\"$WORK_DIR\", got: {call_line}",
        )
        for forbidden_ctx in ("if ", "! ", "&&", "||"):
            self.assertNotIn(forbidden_ctx, call_line, f"Conditional context disables errexit: {call_line}")

        # 2. Live repro against installpackage-homebox: fail mktemp inside the helper and prove
        #    errexit aborts immediately without writing /page-1.json or calling the releases API,
        #    that TMPDIR was scoped to WORK_DIR, and that EXIT cleanup removes WORK_DIR.
        real_mktemp = shutil.which("mktemp")
        self.assertIsNotNone(real_mktemp)
        mktemp_log = self.root / "mktemp-args.log"
        mktemp_shim = self.mock_bin / "mktemp"
        mktemp_shim.write_text(
            "#!/usr/bin/env python3\n"
            "import os, sys\n"
            "args = sys.argv[1:]\n"
            f"with open({str(mktemp_log)!r}, 'a', encoding='utf-8') as fh:\n"
            "    fh.write(' '.join(args) + '\\n')\n"
            "if any('af-gh-releases.' in a for a in args):\n"
            "    sys.stderr.write('mktemp: failed to create directory via template (simulated)\\n')\n"
            "    sys.exit(1)\n"
            f"os.execv({real_mktemp!r}, [{real_mktemp!r}, *args])\n",
            encoding="utf-8",
        )
        mktemp_shim.chmod(0o755)
        try:
            res = self._run_install({"AF_UPDATE_CHANNEL": "nightly"})
        finally:
            mktemp_shim.unlink(missing_ok=True)

        self._assert_refused_without_install(res)
        self.assertNotIn(
            "/page-1.json",
            res.stderr,
            "helper continued after mktemp failure and targeted /page-1.json:\n" + res.stderr,
        )
        logged_calls = mktemp_log.read_text(encoding="utf-8").splitlines()
        helper_mktemp = [line for line in logged_calls if "af-gh-releases." in line]
        self.assertEqual(len(helper_mktemp), 1, f"Expected helper mktemp call, got: {logged_calls}")
        self.assertIn(
            f"{self.root}/var/tmp/aetherflow-scratch/homebox-work-",
            helper_mktemp[0],
            f"Helper TMPDIR was not scoped to WORK_DIR: {helper_mktemp[0]}",
        )
        api_curls = [c for c in self._sh_commands() if c[0] == "curl" and "/releases?" in c[1]]
        self.assertEqual(api_curls, [], f"Helper continued to curl after mktemp failure: {api_curls}")
        scratch = self.root / "var/tmp/aetherflow-scratch"
        self.assertEqual(sorted(p.name for p in scratch.iterdir()), [], "WORK_DIR leaked after helper failure")

    def test_unconditional_semver_overrides_ambient_debian_scheme(self):
        # Install Nightly RC 0.28.0-rc.2 first.
        r1 = self._run_install({"AF_UPDATE_CHANNEL": "nightly"})
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual(self._receipt(), NIGHTLY_RC_2)

        # Even if a caller supplies AF_VERSION_SCHEME=debian (where rc sorts above final),
        # installpackage-homebox hard-sets AF_VERSION_SCHEME=semver so 0.28.0-rc.2 -> 0.28.0 succeeds.
        self._build_releases(latest_tag=f"v{PROMOTED_STABLE}", include_promoted=True)
        r2 = self._run_install({
            "AF_PACKAGE_ACTION": "update",
            "AF_UPDATE_CHANNEL": "stable",
            "AF_VERSION_SCHEME": "debian",
        })
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(self._receipt(), PROMOTED_STABLE)

    def test_nightly_tag_pattern_matches_catalog_spec_and_trap_arms_before_work_dir(self):
        spec = json.loads((ROOT / "config/package_automation.json").read_text(encoding="utf-8"))
        nightly_spec = spec["homebox"]["channels"]["nightly"]
        self.assertEqual(nightly_spec["version_scheme"], "semver")
        self.assertIs(nightly_spec["comparable_with_stable"], True)

        installer_src = (ROOT / "packages/package/install/installpackage-homebox").read_text(encoding="utf-8")
        m = re.search(r"^HOMEBOX_NIGHTLY_TAG_PATTERN='([^']+)'$", installer_src, re.MULTILINE)
        self.assertIsNotNone(m, "HOMEBOX_NIGHTLY_TAG_PATTERN assignment not found in installpackage-homebox")
        self.assertEqual(
            m.group(1),
            nightly_spec["tag_pattern"],
            "HOMEBOX_NIGHTLY_TAG_PATTERN drifted from config/package_automation.json",
        )

        # F10: EXIT cleanup trap must be armed before WORK_DIR creation.
        trap_pos = installer_src.find("trap 'homebox_pre_stage_exit $?' EXIT")
        workdir_pos = installer_src.find('WORK_DIR="$(mktemp -d "${SCRATCH_ROOT}/${PACKAGE_NAME}-work-XXXXXX")"')
        self.assertGreater(trap_pos, 0)
        self.assertGreater(workdir_pos, 0)
        self.assertLess(trap_pos, workdir_pos, "EXIT trap must be armed before WORK_DIR creation")


if __name__ == "__main__":
    unittest.main()
