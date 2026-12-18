"""Update-channel tests for the Bazarr installer."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, common_functions, read_common_sh_source, replace_paths_once


FAKE_HOST_COMMAND = r'''#!/usr/bin/python3
import json, os, pathlib, shutil, subprocess, sys

root = pathlib.Path(os.environ["TEST_ROOT"])
cmd = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([cmd, *args]) + "\n")

if cmd == "dpkg":
    if "--compare-versions" in args:
        if os.path.exists("/usr/bin/dpkg"):
            sys.exit(subprocess.run(["/usr/bin/dpkg", *args]).returncode)
        sys.path.insert(0, "__AF_TESTS_DIR__")
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    print(os.environ.get("TEST_ARCH", "amd64"))
elif cmd == "curl":
    if "-K" in args:
        idx = args.index("-K")
        if idx + 1 < len(args) and args[idx + 1] == "-":
            sys.stdin.read()
    url = next((a for a in reversed(args) if a.startswith("http://") or a.startswith("https://")), "")
    out_path = None
    if "-o" in args:
        out_path = args[args.index("-o") + 1]
    write_out = None
    if "-w" in args:
        write_out = args[args.index("-w") + 1]

    if url.startswith("http://127.0.0.1:"):
        print('{"status":"OK"}')
        sys.exit(0)

    routes = json.loads((root / "curl-routes.json").read_text(encoding="utf-8"))
    if url not in routes:
        sys.stderr.write(f"mock curl 404 for {url}\n")
        sys.exit(22)
    entry = routes[url]
    if "exit" in entry:
        sys.exit(int(entry["exit"]))
    if "redirect_effective" in entry and write_out == "%{url_effective}":
        if out_path and out_path != "/dev/null":
            pathlib.Path(out_path).write_text("", encoding="utf-8")
        sys.stdout.write(entry["redirect_effective"])
        sys.exit(0)
    if "file" in entry:
        src = pathlib.Path(entry["file"])
        if out_path:
            shutil.copyfile(src, out_path)
        else:
            sys.stdout.buffer.write(src.read_bytes())
        sys.exit(0)
    body = entry["json"] if "json" in entry else entry.get("text", "")
    if not isinstance(body, str):
        body = json.dumps(body)
    if out_path and out_path != "/dev/null":
        pathlib.Path(out_path).write_text(body, encoding="utf-8")
    else:
        sys.stdout.write(body)
    sys.exit(0)
elif cmd == "python3":
    if len(args) >= 3 and args[0] == "-m" and args[1] == "venv":
        venv_dir = pathlib.Path(args[2])
        bin_dir = venv_dir / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        pip = bin_dir / "pip"
        pip.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        pip.chmod(0o755)
        py = bin_dir / "python3"
        py.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        py.chmod(0o755)
        sys.exit(0)
    sys.exit(subprocess.run(["/usr/bin/python3", *args]).returncode)
elif cmd == "systemctl":
    active = root / "active-bazarr"
    if args and args[0] == "show":
        print("LoadState=loaded\nActiveState=" + ("active" if active.exists() else "inactive"))
    elif args and args[0] == "is-active":
        sys.exit(0 if active.exists() else 3)
    elif args and args[0] == "stop":
        active.unlink(missing_ok=True)
    elif args and args[0] in ("enable", "restart", "start"):
        active.touch()
elif cmd == "mv":
    sys.exit(subprocess.run(["/usr/bin/mv", *args]).returncode)
elif cmd == "getent":
    sys.exit(2)
elif cmd in ("apt-get", "id", "chown", "useradd", "userdel", "groupdel", "sleep"):
    sys.exit(0)
else:
    raise RuntimeError((cmd, args))
'''


class BazarrUpdateChannelTests(unittest.TestCase):
    REPO = "morpheus65535/bazarr"
    _HELPERS_TEMPLATE = None

    @classmethod
    def _get_helpers_template(cls):
        if cls._HELPERS_TEMPLATE is None:
            source = read_common_sh_source()
            helpers = source[source.index("command_exists()"):source.index("lock_path()")]
            helpers += common_functions(
                "github_latest_tag",
                "af_github_latest_release_json",
                "af_extract_zip_archive",
                "systemd_unit_inactive",
                "stop_systemd_unit",
                "verify_systemd_service_active",
                "wait_for_service_ready",
                "snapshot_app_state",
                "restore_app_state",
                "safe_restore_path_from_backup",
                "af_write_failure_receipt",
            )
            cls._HELPERS_TEMPLATE = helpers
        return cls._HELPERS_TEMPLATE

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="af-bazarr-chan-")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for directory in (
            "bin",
            "opt/AetherFlow/packages",
            "var/log/aetherflow",
            "var/tmp",
            "var/lib/bazarr/config",
            "var/backups",
            "etc/systemd/system",
            "install",
            "tmp",
            "opt",
            "artifacts",
        ):
            (self.root / directory).mkdir(parents=True, exist_ok=True)

        fake_cmd = FAKE_HOST_COMMAND.replace("__AF_TESTS_DIR__", str(Path(__file__).resolve().parent))
        for command in (
            "dpkg",
            "curl",
            "python3",
            "systemctl",
            "getent",
            "apt-get",
            "id",
            "chown",
            "useradd",
            "userdel",
            "groupdel",
            "sleep",
            "mv",
        ):
            exe = self.root / "bin" / command
            exe.write_text(fake_cmd, encoding="utf-8")
            exe.chmod(0o755)

        helpers = self.rebase(self._get_helpers_template())
        stubs = r'''set -euo pipefail
MASTER_USER=fixture-user
MASTER_PASS=fixture-password
require_root() { :; }
log_info() { printf '%s\n' "$*" >> "$LOGFILE"; }
log_warn() { printf '%s\n' "$*" >> "$LOGFILE"; }
print_error() { printf '%s\n' "$*" >&2; }
print_warn() { printf '%s\n' "$*" >&2; }
report_progress() { printf '%s\n' "$*" >> "$TEST_ROOT/progress"; }
write_lock() { printf 'installed\n' > "$TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; }
remove_lock() { rm -f "$TEST_ROOT/install/.$1.lock"; }
'''
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(stubs + helpers, encoding="utf-8")
        self.routes = {}

    def rebase(self, source):
        return replace_paths_once(
            source,
            [
                (prefix, str(self.root) + prefix)
                for prefix in ("/opt", "/etc/", "/var/", "/tmp/", "/run/", "/install", "/home/", "/usr/local/")
            ],
        )

    def make_zip(self, label, version):
        zip_path = self.root / "artifacts" / f"bazarr-{label}.zip"
        with zipfile.ZipFile(zip_path, "w") as zf:
            zf.writestr("bazarr.py", "#!/usr/bin/env python3\nprint('bazarr fixture')\n")
            zf.writestr("requirements.txt", "")
            zf.writestr("VERSION", f"v{version}\n")
        sha = hashlib.sha256(zip_path.read_bytes()).hexdigest()
        return zip_path, sha

    def asset_entry(self, version, sha=None, url_override=None):
        url = url_override or f"https://github.com/{self.REPO}/releases/download/v{version}/bazarr.zip"
        item = {"name": "bazarr.zip", "browser_download_url": url}
        if sha is not None:
            item["digest"] = sha if ":" in sha else f"sha256:{sha}"
        return item, url

    def seed_existing_install(self, version, config_kind="yaml", branch="master", auto_update="true"):
        app_dir = self.root / "opt/bazarr"
        app_dir.mkdir(parents=True, exist_ok=True)
        (app_dir / "bazarr.py").write_text("print('old')\n", encoding="utf-8")
        (app_dir / "VERSION").write_text(f"v{version}\n", encoding="utf-8")
        (app_dir / ".af-version").write_text(f"{version}\n", encoding="utf-8")
        (self.root / "install/.bazarr.lock").write_text("installed\n", encoding="utf-8")
        (self.root / "active-bazarr").touch()

        cfg_dir = self.root / "var/lib/bazarr/config"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        if config_kind == "ini":
            (cfg_dir / "config.ini").write_text(
                f"[auth]\nusername = retained\n[general]\nport = 16767\nbranch = {branch}\nauto_update = {auto_update}\n",
                encoding="utf-8",
            )
        else:
            (cfg_dir / "config.yaml").write_text(
                f"auth:\n  type: form\n  username: retained-user\ngeneral:\n  ip: 127.0.0.1\n  port: 16767\n  branch: {branch}\n  auto_update: {auto_update}\n",
                encoding="utf-8",
            )

    def run_installer(self, **env_overrides):
        (self.root / "curl-routes.json").write_text(json.dumps(self.routes), encoding="utf-8")
        commands_log = self.root / "commands.jsonl"
        if commands_log.exists():
            commands_log.unlink()

        source = (ROOT / "packages/package/install/installpackage-bazarr").read_text(encoding="utf-8")
        rebased = self.rebase(source)
        remaining = rebased.replace(str(self.root), "__FIXTURE__")
        self.assertIsNone(
            re.search(r'(?<![\w/])/(?:opt|etc|var|tmp|install|home)(?=[/\s"\'])', remaining),
            "Unrebased path left in installpackage-bazarr",
        )
        script = self.root / "install-bazarr.sh"
        script.write_text(rebased, encoding="utf-8")

        env = {
            key: val
            for key, val in os.environ.items()
            if key
            not in (
                "AF_UPDATE_CHANNEL",
                "AF_TARGET_VERSION",
                "AF_CHANNEL_SWITCH",
                "AF_VERSION_SCHEME",
                "AF_ALLOW_DOWNGRADE",
                "AF_DOWNLOAD_SHA256",
            )
        }
        env.update(
            {
                "PATH": f"{self.root}/bin:{os.environ['PATH']}",
                "TEST_ROOT": str(self.root),
                "AF_FIXTURE_ROOT": str(self.root),
                "AF_APP_PORT": "16767",
                "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
                "AETHERFLOW_SKIP_PROVENANCE_VERIFY": "1",
            }
        )
        for key, val in env_overrides.items():
            if val is None:
                env.pop(key, None)
            else:
                env[key] = val

        result = subprocess.run(
            ["bash", str(script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        calls = (
            [json.loads(line) for line in commands_log.read_text(encoding="utf-8").splitlines() if line.strip()]
            if commands_log.exists()
            else []
        )
        return result, calls

    def curl_urls(self, calls):
        urls = []
        for entry in calls:
            if entry and entry[0] == "curl":
                url = next((a for a in reversed(entry[1:]) if a.startswith("http://") or a.startswith("https://")), None)
                if url and not url.startswith("http://127.0.0.1:"):
                    urls.append(url)
        return urls

    def read_receipt(self):
        return (self.root / "opt/bazarr/.af-version").read_text(encoding="utf-8").strip()

    def test_stable_behaviour_unchanged_and_syncs_master_branch(self):
        for channel_val in (None, "stable"):
            with self.subTest(AF_UPDATE_CHANNEL=channel_val):
                self.setUp()
                self.seed_existing_install("1.6.2", branch="development", auto_update="true")
                zip_path, sha = self.make_zip("stable", "1.6.3")
                asset, dl_url = self.asset_entry("1.6.3", sha=sha)
                self.routes = {
                    f"https://github.com/{self.REPO}/releases/latest": {
                        "redirect_effective": f"https://github.com/{self.REPO}/releases/tag/v1.6.3"
                    },
                    f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.3": {
                        "json": {"tag_name": "v1.6.3", "draft": False, "prerelease": False, "assets": [asset]}
                    },
                    dl_url: {"file": str(zip_path)},
                }
                res, calls = self.run_installer(AF_UPDATE_CHANNEL=channel_val)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(self.read_receipt(), "1.6.3")
                yaml_text = (self.root / "var/lib/bazarr/config/config.yaml").read_text(encoding="utf-8")
                self.assertRegex(yaml_text, r"(?m)^  branch: master$")
                self.assertRegex(yaml_text, r"(?m)^  auto_update: false$")
                self.assertIn("username: retained-user", yaml_text)
                unit_text = (self.root / "etc/systemd/system/bazarr.service").read_text(encoding="utf-8")
                self.assertIn("--no-update", unit_text)
                urls = self.curl_urls(calls)
                self.assertIn(dl_url, urls)
                self.assertTrue(any("/releases/latest" in u for u in urls))

    def test_nightly_with_target_version_installs_beta_and_syncs_yaml(self):
        for target in ("1.6.4-beta.3", "v1.6.4-beta.3"):
            with self.subTest(AF_TARGET_VERSION=target):
                self.setUp()
                zip_path, sha = self.make_zip("beta3", "1.6.4-beta.3")
                asset, dl_url = self.asset_entry("1.6.4-beta.3", sha=sha)
                self.routes = {
                    f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.4-beta.3": {
                        "json": {
                            "tag_name": "v1.6.4-beta.3",
                            "draft": False,
                            "prerelease": True,
                            "assets": [asset],
                        }
                    },
                    dl_url: {"file": str(zip_path)},
                }
                res, calls = self.run_installer(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_TARGET_VERSION=target,
                    AF_VERSION_SCHEME="semver",
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(self.read_receipt(), "1.6.4-beta.3")
                yaml_text = (self.root / "var/lib/bazarr/config/config.yaml").read_text(encoding="utf-8")
                self.assertRegex(yaml_text, r"(?m)^  branch: development$")
                self.assertRegex(yaml_text, r"(?m)^  auto_update: false$")
                unit_text = (self.root / "etc/systemd/system/bazarr.service").read_text(encoding="utf-8")
                self.assertIn("--no-update", unit_text)
                urls = self.curl_urls(calls)
                self.assertIn(dl_url, urls)
                self.assertFalse(any("/releases/latest" in u for u in urls))

    def test_nightly_without_target_version_selects_highest_semver_beta_or_final(self):
        # 1) Highest matching beta wins (beta.10 > beta.3 > 1.6.3; draft and non-matching alpha skipped)
        zip_path, sha = self.make_zip("beta10", "1.6.4-beta.10")
        asset_b10, dl_b10 = self.asset_entry("1.6.4-beta.10", sha=sha)
        asset_b3, _ = self.asset_entry("1.6.4-beta.3", sha="1" * 64)
        asset_stable, _ = self.asset_entry("1.6.3", sha="2" * 64)
        asset_alpha, _ = self.asset_entry("9.0.0-alpha.1", sha="3" * 64)
        asset_draft, _ = self.asset_entry("9.9.9-beta.1", sha="4" * 64)
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases?per_page=100&page=1": {
                "json": [
                    {"tag_name": "v9.9.9-beta.1", "draft": True, "prerelease": True, "assets": [asset_draft]},
                    {"tag_name": "v9.0.0-alpha.1", "draft": False, "prerelease": True, "assets": [asset_alpha]},
                    {"tag_name": "v1.6.4-beta.3", "draft": False, "prerelease": True, "assets": [asset_b3]},
                    {"tag_name": "v1.6.4-beta.10", "draft": False, "prerelease": True, "assets": [asset_b10]},
                    {"tag_name": "v1.6.3", "draft": False, "prerelease": False, "assets": [asset_stable]},
                ]
            },
            dl_b10: {"file": str(zip_path)},
        }
        res, calls = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.read_receipt(), "1.6.4-beta.10")
        self.assertIn(dl_b10, self.curl_urls(calls))

        # 2) Final v1.6.4 beats v1.6.4-beta.10 on nightly
        self.setUp()
        zip_final, sha_final = self.make_zip("final164", "1.6.4")
        asset_final, dl_final = self.asset_entry("1.6.4", sha=sha_final)
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases?per_page=100&page=1": {
                "json": [
                    {"tag_name": "v1.6.4-beta.10", "draft": False, "prerelease": True, "assets": [asset_b10]},
                    {"tag_name": "v1.6.4", "draft": False, "prerelease": False, "assets": [asset_final]},
                ]
            },
            dl_final: {"file": str(zip_final)},
        }
        res, calls = self.run_installer(AF_UPDATE_CHANNEL="nightly")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.read_receipt(), "1.6.4")
        self.assertIn(dl_final, self.curl_urls(calls))

    def test_legacy_config_ini_branch_and_auto_update_sync_both_channels(self):
        self.seed_existing_install("1.6.3", config_kind="ini", branch="master", auto_update="True")
        zip_n, sha_n = self.make_zip("ini-nightly", "1.6.4-beta.3")
        asset_n, dl_n = self.asset_entry("1.6.4-beta.3", sha=sha_n)
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.4-beta.3": {
                "json": {"tag_name": "v1.6.4-beta.3", "draft": False, "prerelease": True, "assets": [asset_n]}
            },
            dl_n: {"file": str(zip_n)},
        }
        res, _ = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="1.6.4-beta.3",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        ini_text = (self.root / "var/lib/bazarr/config/config.ini").read_text(encoding="utf-8")
        self.assertRegex(ini_text, r"(?m)^branch = development$")
        self.assertRegex(ini_text, r"(?m)^auto_update = False$")
        self.assertFalse((self.root / "var/lib/bazarr/config/config.yaml").exists())

        # Now switch back to stable -> branch returns to master in config.ini
        zip_s, sha_s = self.make_zip("ini-stable", "1.6.4")
        asset_s, dl_s = self.asset_entry("1.6.4", sha=sha_s)
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.4": {
                "json": {"tag_name": "v1.6.4", "draft": False, "prerelease": False, "assets": [asset_s]}
            },
            dl_s: {"file": str(zip_s)},
        }
        res2, _ = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="1.6.4",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(self.read_receipt(), "1.6.4")
        ini_text2 = (self.root / "var/lib/bazarr/config/config.ini").read_text(encoding="utf-8")
        self.assertRegex(ini_text2, r"(?m)^branch = master$")
        self.assertRegex(ini_text2, r"(?m)^auto_update = False$")

    def test_channel_switch_receipts_and_same_channel_downgrade_blocked(self):
        # 1) Nightly 1.6.4-beta.3 -> Stable 1.6.4 (prerelease -> final) with AF_CHANNEL_SWITCH=1
        self.seed_existing_install("1.6.4-beta.3", branch="development", auto_update="false")
        zip_s, sha_s = self.make_zip("switch-final", "1.6.4")
        asset_s, dl_s = self.asset_entry("1.6.4", sha=sha_s)
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.4": {
                "json": {"tag_name": "v1.6.4", "draft": False, "prerelease": False, "assets": [asset_s]}
            },
            dl_s: {"file": str(zip_s)},
        }
        res, _ = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="1.6.4",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.read_receipt(), "1.6.4")
        yaml_text = (self.root / "var/lib/bazarr/config/config.yaml").read_text(encoding="utf-8")
        self.assertRegex(yaml_text, r"(?m)^  branch: master$")

        # 2) Nightly 1.6.4-beta.3 -> Nightly 1.6.4-beta.2 WITHOUT AF_CHANNEL_SWITCH -> blocked
        self.setUp()
        self.seed_existing_install("1.6.4-beta.3", branch="development", auto_update="false")
        zip_old, sha_old = self.make_zip("beta2", "1.6.4-beta.2")
        asset_old, dl_old = self.asset_entry("1.6.4-beta.2", sha=sha_old)
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.4-beta.2": {
                "json": {"tag_name": "v1.6.4-beta.2", "draft": False, "prerelease": True, "assets": [asset_old]}
            },
            dl_old: {"file": str(zip_old)},
        }
        res_down, _ = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="0",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="1.6.4-beta.2",
        )
        self.assertNotEqual(res_down.returncode, 0)
        self.assertEqual(self.read_receipt(), "1.6.4-beta.3")

    def test_fail_closed_on_missing_digest_tampered_zip_bad_version_or_bad_channel(self):
        # Missing digest -> fail closed before downloading zip
        asset_no_digest, dl_url = self.asset_entry("1.6.4-beta.3", sha=None)
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.4-beta.3": {
                "json": {
                    "tag_name": "v1.6.4-beta.3",
                    "draft": False,
                    "prerelease": True,
                    "assets": [asset_no_digest],
                }
            }
        }
        res, calls = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION="1.6.4-beta.3")
        self.assertNotEqual(res.returncode, 0)
        self.assertNotIn(dl_url, self.curl_urls(calls))
        self.assertFalse((self.root / "install/.bazarr.lock").exists())

        # Tampered zip bytes -> fail closed
        self.setUp()
        zip_path, _ = self.make_zip("tampered", "1.6.4-beta.3")
        asset_bad_sha, dl_url = self.asset_entry("1.6.4-beta.3", sha="0" * 64)
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.4-beta.3": {
                "json": {
                    "tag_name": "v1.6.4-beta.3",
                    "draft": False,
                    "prerelease": True,
                    "assets": [asset_bad_sha],
                }
            },
            dl_url: {"file": str(zip_path)},
        }
        res, _ = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION="1.6.4-beta.3")
        self.assertNotEqual(res.returncode, 0)
        self.assertFalse((self.root / "install/.bazarr.lock").exists())

        # Untrusted download URL -> fail closed
        self.setUp()
        asset_bad_url, bad_url = self.asset_entry(
            "1.6.4-beta.3",
            sha="a" * 64,
            url_override="https://evil.example/bazarr.zip",
        )
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.4-beta.3": {
                "json": {
                    "tag_name": "v1.6.4-beta.3",
                    "draft": False,
                    "prerelease": True,
                    "assets": [asset_bad_url],
                }
            }
        }
        res, calls = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION="1.6.4-beta.3")
        self.assertNotEqual(res.returncode, 0)
        self.assertNotIn(bad_url, self.curl_urls(calls))

        # Draft release -> fail closed
        self.setUp()
        asset_draft, _ = self.asset_entry("1.6.4-beta.3", sha="a" * 64)
        self.routes = {
            f"https://api.github.com/repos/{self.REPO}/releases/tags/v1.6.4-beta.3": {
                "json": {
                    "tag_name": "v1.6.4-beta.3",
                    "draft": True,
                    "prerelease": True,
                    "assets": [asset_draft],
                }
            }
        }
        res, _ = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION="1.6.4-beta.3")
        self.assertNotEqual(res.returncode, 0)

        # Bad AF_TARGET_VERSION -> fail closed before any curl call
        for bad_ver in ("latest", "1.6.4-alpha.1", "../v1.6.4", "1.6.4;id", "not-a-version"):
            with self.subTest(bad_ver=bad_ver):
                self.setUp()
                self.routes = {}
                res, calls = self.run_installer(AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=bad_ver)
                self.assertNotEqual(res.returncode, 0)
                self.assertEqual(self.curl_urls(calls), [])

        # Invalid AF_UPDATE_CHANNEL -> fail closed before apt/curl/systemctl
        self.setUp()
        self.routes = {}
        res, calls = self.run_installer(AF_UPDATE_CHANNEL="beta")
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", res.stderr)
        self.assertFalse(
            any(c and c[0] in ("apt-get", "curl", "systemctl", "useradd") for c in calls),
            f"Unexpected host commands invoked on invalid channel: {calls}",
        )


if __name__ == "__main__":
    unittest.main()
