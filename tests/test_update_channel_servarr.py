"""Update-channel tests for Servarr installers (sonarr, radarr, lidarr, prowlarr)."""

import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
import xml.etree.ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, common_functions, read_common_sh_source, replace_paths_once, shell_mock


SERVARR_APPS = {
    "sonarr": {
        "repo": "Sonarr/Sonarr",
        "title": "Sonarr",
        "stable_branch": "main",
        "asset_flavor": "linux",
        "stable_ver": "4.0.20.3014",
        "nightly_ver": "5.0.0.3119",
        "older_nightly_ver": "5.0.0.3041",
        "port": "18989",
    },
    "radarr": {
        "repo": "Radarr/Radarr",
        "title": "Radarr",
        "stable_branch": "master",
        "asset_flavor": "linux-core",
        "stable_ver": "7.0.3.10918",
        "nightly_ver": "7.1.1.11035",
        "older_nightly_ver": "7.1.0.10948",
        "port": "17878",
    },
    "lidarr": {
        "repo": "Lidarr/Lidarr",
        "title": "Lidarr",
        "stable_branch": "master",
        "asset_flavor": "linux-core",
        "stable_ver": "3.1.6.5079",
        "nightly_ver": "4.0.0.5292",
        "older_nightly_ver": "3.2.1.5196",
        "port": "18686",
    },
    "prowlarr": {
        "repo": "Prowlarr/Prowlarr",
        "title": "Prowlarr",
        "stable_branch": "master",
        "asset_flavor": "linux-core",
        "stable_ver": "3.1.0.5799",
        "nightly_ver": "3.2.0.5840",
        "older_nightly_ver": "3.0.2.5777",
        "port": "19696",
    },
}


# Each installer run starts these commands dozens of times, so they are shell rather than Python.
FAKE_HOST_COMMAND = shell_mock(r"""
cmd=${0##*/}
CALL_LOG=$TEST_ROOT/commands.jsonl
log_call "$cmd" "$@"
case $cmd in
    dpkg)
        case " $* " in *' --compare-versions '*) compare_versions "$@" ;; esac
        echo "${TEST_ARCH:-amd64}" ;;
    curl)
        parse_curl_args "$@"
        case $url in http://127.0.0.1:*) echo '{"status":"OK"}'; exit 0 ;; esac
        while read -r known kind value; do
            [ "$known" = "$url" ] || continue
            case $kind in
                exit) exit "$value" ;;
                redirect)
                    [ "$write_out" != '%{url_effective}' ] || printf %s "$value"
                    [ -z "$output" ] || : > "$output" ;;
                file) send_body "$value" ;;
            esac
            exit 0
        done < "$TEST_ROOT/curl-routes"
        echo "mock curl 404 for $url" >&2
        exit 22 ;;
    systemctl)
        active=$TEST_ROOT/active-$TEST_APP
        case ${1:-} in
            show)
                [ -e "$active" ] && state=active || state=inactive
                printf 'LoadState=loaded\nActiveState=%s\n' "$state" ;;
            is-active) [ -e "$active" ] || exit 3 ;;
            stop) /usr/bin/rm -f -- "$active" ;;
            enable | restart | start) : > "$active" ;;
        esac ;;
    tar)
        previous=
        for arg; do
            if [ "$previous" = -C ]; then
                case $(/usr/bin/readlink -f -- "$arg")/ in
                    "$(/usr/bin/readlink -f -- "$TEST_ROOT")"/*) ;;
                    *) echo "Extraction escaped fixture root: $arg" >&2; exit 1 ;;
                esac
            fi
            previous=$arg
        done
        exec /usr/bin/tar "$@" ;;
    mv) exec /usr/bin/mv "$@" ;;
    getent) exit 2 ;;
    apt-get | id | chown | useradd | userdel | groupdel | sleep) ;;
    *) echo "unexpected host command: $cmd $*" >&2; exit 1 ;;
esac
""")


class ServarrChannelFixture(unittest.TestCase):
    _HELPERS_TEMPLATE = None

    @classmethod
    def _get_helpers_template(cls):
        if cls._HELPERS_TEMPLATE is None:
            source = read_common_sh_source()
            helpers = source[source.index("command_exists()"):source.index("lock_path()")]
            helpers += common_functions(
                "github_latest_tag",
                "af_github_latest_release_json",
                "systemd_unit_inactive",
                "stop_systemd_unit",
                "purge_systemd_unit",
                "purge_system_user",
                "verify_systemd_service_active",
                "wait_for_service_ready",
                "af_write_failure_receipt",
                "derive_app_password",
            )
            cls._HELPERS_TEMPLATE = helpers
        return cls._HELPERS_TEMPLATE

    def setUp(self):
        prev_tmp = getattr(self, "_tmp", None)
        if prev_tmp is not None:
            prev_tmp.cleanup()
        self._tmp = tempfile.TemporaryDirectory(prefix="af-servarr-chan-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        for directory in (
            "bin",
            "opt/AetherFlow/packages",
            "var/log/aetherflow",
            "var/tmp",
            "var/lib",
            "var/backups",
            "etc/systemd/system",
            "install",
            "tmp",
            "opt",
            "artifacts",
        ):
            (self.root / directory).mkdir(parents=True, exist_ok=True)

        for command in (
            "dpkg",
            "curl",
            "systemctl",
            "getent",
            "apt-get",
            "id",
            "chown",
            "useradd",
            "userdel",
            "groupdel",
            "sleep",
            "tar",
            "mv",
        ):
            exe = self.root / "bin" / command
            exe.write_text(FAKE_HOST_COMMAND, encoding="utf-8")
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
seed_servarr_master_user() { printf '%s\n' "$*" >> "$TEST_ROOT/credentials-seed"; }
write_lock() { printf 'installed\n' > "$TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; [[ -z "${AF_ARCHIVE_BACKUP:-}" ]] || rm -f "$AF_ARCHIVE_BACKUP/.af-archive-pending"; }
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

    def make_tarball(self, app, label, binary_version):
        title = SERVARR_APPS[app]["title"]
        tar_path = self.root / "artifacts" / f"{app}-{label}.tar.gz"
        script = f"#!/bin/sh\nprintf '{title} version {binary_version}\\n'\n".encode("utf-8")
        with tarfile.open(tar_path, "w:gz") as tf:
            info = tarfile.TarInfo(name=f"{title}/{title}")
            info.size = len(script)
            info.mode = 0o755
            tf.addfile(info, io.BytesIO(script))
            marker = f"{app}:{label}:{binary_version}\n".encode("utf-8")
            minfo = tarfile.TarInfo(name=f"{title}/release.txt")
            minfo.size = len(marker)
            minfo.mode = 0o644
            tf.addfile(minfo, io.BytesIO(marker))
        sha = hashlib.sha256(tar_path.read_bytes()).hexdigest()
        return tar_path, sha

    def asset_entry(self, app, branch, version, arch="x64", sha=None, url_override=None):
        spec = SERVARR_APPS[app]
        name = f"{spec['title']}.{branch}.{version}.{spec['asset_flavor']}-{arch}.tar.gz"
        url = url_override or f"https://github.com/{spec['repo']}/releases/download/v{version}/{name}"
        item = {"name": name, "browser_download_url": url}
        if sha is not None:
            item["digest"] = sha if ":" in sha else f"sha256:{sha}"
        return item, url

    def seed_existing_config(self, app, branch, auto_update="True", installed_ver=None):
        cfg = self.root / f"var/lib/{app}/config.xml"
        cfg.parent.mkdir(parents=True, exist_ok=True)
        cfg.write_text(
            f"<Config><Port>{SERVARR_APPS[app]['port']}</Port>"
            f"<ApiKey>retained-api-key</ApiKey>"
            f"<Branch>{branch}</Branch>"
            f"<UpdateAutomatically>{auto_update}</UpdateAutomatically></Config>\n",
            encoding="utf-8",
        )
        if installed_ver is not None:
            title = SERVARR_APPS[app]["title"]
            app_dir = self.root / f"opt/{title}"
            app_dir.mkdir(parents=True, exist_ok=True)
            (app_dir / ".af-version").write_text(f"{installed_ver}\n", encoding="utf-8")
            exe = app_dir / title
            exe.write_text(f"#!/bin/sh\nprintf '{title} version {installed_ver}\\n'\n", encoding="utf-8")
            exe.chmod(0o755)
            (self.root / f"install/.{app}.lock").write_text("installed\n", encoding="utf-8")
            (self.root / f"active-{app}").touch()

    def write_curl_routes(self):
        """Write one `URL KIND VALUE` line per route for the curl mock; JSON bodies become files."""
        lines = []
        for index, (url, entry) in enumerate(self.routes.items()):
            if "json" in entry:
                body = self.root / f"curl-body-{index}"
                body.write_text(json.dumps(entry["json"]), encoding="utf-8")
                entry = {"file": str(body)}
            elif "redirect_effective" in entry:
                entry = {"redirect": entry["redirect_effective"]}
            ((kind, value),) = entry.items()
            lines.append(f"{url} {kind} {value}\n")
        (self.root / "curl-routes").write_text("".join(lines), encoding="utf-8")

    def run_installer(self, app, **env_overrides):
        self.write_curl_routes()
        commands_log = self.root / "commands.jsonl"
        if commands_log.exists():
            commands_log.unlink()

        source = (ROOT / f"packages/package/install/installpackage-{app}").read_text(encoding="utf-8")
        rebased = self.rebase(source)
        remaining = rebased.replace(str(self.root), "__FIXTURE__")
        self.assertIsNone(
            re.search(r'(?<![\w/])/(?:opt|etc|var|tmp|install|home)(?=[/\s"\'])', remaining),
            f"Unrebased path left in installpackage-{app}",
        )
        script = self.root / f"install-{app}.sh"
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
                "TEST_APP": app,
                "AF_APP_PORT": SERVARR_APPS[app]["port"],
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
            timeout=120,
        )
        calls = (
            [json.loads(line) for line in commands_log.read_text(encoding="utf-8").splitlines() if line.strip()]
            if commands_log.exists()
            else []
        )
        return result, calls

    def read_config_xml(self, app):
        cfg = self.root / f"var/lib/{app}/config.xml"
        root = ET.fromstring(cfg.read_text(encoding="utf-8"))
        return {child.tag: child.text for child in root}

    def read_receipt(self, app):
        title = SERVARR_APPS[app]["title"]
        return (self.root / f"opt/{title}/.af-version").read_text(encoding="utf-8").strip()

    def curl_urls(self, calls):
        urls = []
        for entry in calls:
            if entry and entry[0] == "curl":
                url = next((a for a in reversed(entry[1:]) if a.startswith("http://") or a.startswith("https://")), None)
                if url and not url.startswith("http://127.0.0.1:"):
                    urls.append(url)
        return urls


class ServarrUpdateChannelTests(ServarrChannelFixture):
    def test_stable_behaviour_unchanged_and_config_synced(self):
        for app, spec in SERVARR_APPS.items():
            for channel_val in (None, "stable"):
                with self.subTest(app=app, AF_UPDATE_CHANNEL=channel_val):
                    self.setUp()
                    self.seed_existing_config(app, branch="develop", auto_update="True")
                    tar_path, sha = self.make_tarball(app, "stable", spec["stable_ver"])
                    asset, dl_url = self.asset_entry(app, spec["stable_branch"], spec["stable_ver"], sha=sha)
                    self.routes = {
                        f"https://github.com/{spec['repo']}/releases/latest": {
                            "redirect_effective": f"https://github.com/{spec['repo']}/releases/tag/v{spec['stable_ver']}"
                        },
                        f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['stable_ver']}": {
                            "json": {
                                "tag_name": f"v{spec['stable_ver']}",
                                "draft": False,
                                "prerelease": False,
                                "assets": [asset],
                            }
                        },
                        dl_url: {"file": str(tar_path)},
                    }
                    res, calls = self.run_installer(app, AF_UPDATE_CHANNEL=channel_val)
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    self.assertEqual(self.read_receipt(app), spec["stable_ver"])
                    cfg = self.read_config_xml(app)
                    self.assertEqual(cfg["Branch"], spec["stable_branch"])
                    self.assertEqual(cfg["UpdateAutomatically"], "False")
                    self.assertEqual(cfg["ApiKey"], "retained-api-key")
                    self.assertNotIn("UpdateMechanism", cfg)
                    urls = self.curl_urls(calls)
                    self.assertIn(dl_url, urls)
                    self.assertTrue(any("/releases/latest" in u for u in urls))

    def test_nightly_without_target_version_discovers_highest_release_and_skips_drafts(self):
        for app, spec in SERVARR_APPS.items():
            with self.subTest(app=app):
                self.setUp()
                tar_path, sha = self.make_tarball(app, "nightly-auto", spec["nightly_ver"])
                dev_asset, dl_url = self.asset_entry(app, "develop", spec["nightly_ver"], sha=sha)
                old_dev_asset, _ = self.asset_entry(app, "develop", spec["older_nightly_ver"], sha="1" * 64)
                stable_asset, _ = self.asset_entry(app, spec["stable_branch"], spec["stable_ver"], sha="2" * 64)
                draft_asset, _ = self.asset_entry(app, "develop", "99.0.0.1", sha="3" * 64)
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases?per_page=100&page=1": {
                        "json": [
                            {
                                "tag_name": "v99.0.0.1",
                                "draft": True,
                                "prerelease": True,
                                "assets": [draft_asset],
                            },
                            {
                                "tag_name": f"v{spec['older_nightly_ver']}",
                                "draft": False,
                                "prerelease": True,
                                "assets": [old_dev_asset],
                            },
                            {
                                "tag_name": f"v{spec['nightly_ver']}",
                                "draft": False,
                                "prerelease": True,
                                "assets": [dev_asset],
                            },
                            {
                                "tag_name": f"v{spec['stable_ver']}",
                                "draft": False,
                                "prerelease": False,
                                "assets": [stable_asset],
                            },
                        ]
                    },
                    dl_url: {"file": str(tar_path)},
                }
                res, calls = self.run_installer(app, AF_UPDATE_CHANNEL="nightly")
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(self.read_receipt(app), spec["nightly_ver"])
                cfg = self.read_config_xml(app)
                self.assertEqual(cfg["Branch"], "develop")
                self.assertEqual(cfg["UpdateAutomatically"], "False")
                urls = self.curl_urls(calls)
                self.assertIn(dl_url, urls)
                self.assertFalse(any("/releases/latest" in u for u in urls))

    def test_channel_switch_receipts_and_downgrade_protection(self):
        for app, spec in SERVARR_APPS.items():
            # Stable -> Nightly with AF_CHANNEL_SWITCH=1
            with self.subTest(app=app, direction="stable_to_nightly"):
                self.setUp()
                self.seed_existing_config(app, branch=spec["stable_branch"], installed_ver=spec["stable_ver"])
                tar_path, sha = self.make_tarball(app, "s2n", spec["nightly_ver"])
                asset, dl_url = self.asset_entry(app, "develop", spec["nightly_ver"], sha=sha)
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['nightly_ver']}": {
                        "json": {
                            "tag_name": f"v{spec['nightly_ver']}",
                            "draft": False,
                            "prerelease": True,
                            "assets": [asset],
                        }
                    },
                    dl_url: {"file": str(tar_path)},
                }
                res, _ = self.run_installer(
                    app,
                    AF_UPDATE_CHANNEL="nightly",
                    AF_CHANNEL_SWITCH="1",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=spec["nightly_ver"],
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(self.read_receipt(app), spec["nightly_ver"])
                self.assertEqual(self.read_config_xml(app)["Branch"], "develop")

            # Nightly -> Stable with AF_CHANNEL_SWITCH=1 (receipt updated & branch restored)
            with self.subTest(app=app, direction="nightly_to_stable"):
                self.setUp()
                self.seed_existing_config(app, branch="develop", installed_ver=spec["nightly_ver"])
                tar_path, sha = self.make_tarball(app, "n2s", spec["stable_ver"])
                asset, dl_url = self.asset_entry(app, spec["stable_branch"], spec["stable_ver"], sha=sha)
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['stable_ver']}": {
                        "json": {
                            "tag_name": f"v{spec['stable_ver']}",
                            "draft": False,
                            "prerelease": False,
                            "assets": [asset],
                        }
                    },
                    dl_url: {"file": str(tar_path)},
                }
                res, _ = self.run_installer(
                    app,
                    AF_UPDATE_CHANNEL="stable",
                    AF_CHANNEL_SWITCH="1",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=spec["stable_ver"],
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(self.read_receipt(app), spec["stable_ver"])
                self.assertEqual(self.read_config_xml(app)["Branch"], spec["stable_branch"])

            # Nightly -> Older nightly WITHOUT AF_CHANNEL_SWITCH -> rejected
            with self.subTest(app=app, direction="same_channel_downgrade_blocked"):
                self.setUp()
                self.seed_existing_config(app, branch="develop", installed_ver=spec["nightly_ver"])
                tar_path, sha = self.make_tarball(app, "downgrade", spec["older_nightly_ver"])
                asset, dl_url = self.asset_entry(app, "develop", spec["older_nightly_ver"], sha=sha)
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['older_nightly_ver']}": {
                        "json": {
                            "tag_name": f"v{spec['older_nightly_ver']}",
                            "draft": False,
                            "prerelease": True,
                            "assets": [asset],
                        }
                    },
                    dl_url: {"file": str(tar_path)},
                }
                res, _ = self.run_installer(
                    app,
                    AF_UPDATE_CHANNEL="nightly",
                    AF_CHANNEL_SWITCH="0",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=spec["older_nightly_ver"],
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertEqual(self.read_receipt(app), spec["nightly_ver"])

    def test_fail_closed_on_missing_or_bad_digest_bad_version_or_bad_channel(self):
        for app, spec in (("sonarr", SERVARR_APPS["sonarr"]),):
            # Missing digest -> fail closed without downloading artifact
            with self.subTest(app=app, case="missing_digest"):
                self.setUp()
                asset, dl_url = self.asset_entry(app, "develop", spec["nightly_ver"], sha=None)
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['nightly_ver']}": {
                        "json": {
                            "tag_name": f"v{spec['nightly_ver']}",
                            "draft": False,
                            "prerelease": True,
                            "assets": [asset],
                        }
                    },
                }
                res, calls = self.run_installer(
                    app, AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=spec["nightly_ver"]
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertNotIn(dl_url, self.curl_urls(calls))
                self.assertFalse((self.root / f"install/.{app}.lock").exists())

            # Non-sha256 digest -> fail closed
            with self.subTest(app=app, case="non_sha256_digest"):
                self.setUp()
                asset, _ = self.asset_entry(app, "develop", spec["nightly_ver"], sha="sha1:" + "a" * 40)
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['nightly_ver']}": {
                        "json": {
                            "tag_name": f"v{spec['nightly_ver']}",
                            "draft": False,
                            "prerelease": True,
                            "assets": [asset],
                        }
                    },
                }
                res, _ = self.run_installer(
                    app, AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=spec["nightly_ver"]
                )
                self.assertNotEqual(res.returncode, 0)

            # Digest mismatch on downloaded archive -> fail closed
            with self.subTest(app=app, case="digest_mismatch"):
                self.setUp()
                tar_path, _ = self.make_tarball(app, "tampered", spec["nightly_ver"])
                asset, dl_url = self.asset_entry(app, "develop", spec["nightly_ver"], sha="0" * 64)
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['nightly_ver']}": {
                        "json": {
                            "tag_name": f"v{spec['nightly_ver']}",
                            "draft": False,
                            "prerelease": True,
                            "assets": [asset],
                        }
                    },
                    dl_url: {"file": str(tar_path)},
                }
                res, _ = self.run_installer(
                    app, AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=spec["nightly_ver"]
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse((self.root / f"install/.{app}.lock").exists())

            # Untrusted browser_download_url -> fail closed
            with self.subTest(app=app, case="untrusted_download_url"):
                self.setUp()
                asset, bad_url = self.asset_entry(
                    app,
                    "develop",
                    spec["nightly_ver"],
                    sha="a" * 64,
                    url_override=f"https://evil.example/{spec['title']}.develop.{spec['nightly_ver']}.tar.gz",
                )
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['nightly_ver']}": {
                        "json": {
                            "tag_name": f"v{spec['nightly_ver']}",
                            "draft": False,
                            "prerelease": True,
                            "assets": [asset],
                        }
                    },
                }
                res, calls = self.run_installer(
                    app, AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=spec["nightly_ver"]
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertNotIn(bad_url, self.curl_urls(calls))

            # Draft release on targeted fetch -> fail closed
            with self.subTest(app=app, case="draft_release"):
                self.setUp()
                asset, _ = self.asset_entry(app, "develop", spec["nightly_ver"], sha="a" * 64)
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['nightly_ver']}": {
                        "json": {
                            "tag_name": f"v{spec['nightly_ver']}",
                            "draft": True,
                            "prerelease": True,
                            "assets": [asset],
                        }
                    },
                }
                res, _ = self.run_installer(
                    app, AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=spec["nightly_ver"]
                )
                self.assertNotEqual(res.returncode, 0)

            # Bad AF_TARGET_VERSION -> fail closed before any curl call
            for bad_ver in ("latest", "not-a-version", "5.0.0", "../v5.0.0.1", "5.0.0.1;id"):
                with self.subTest(app=app, bad_ver=bad_ver):
                    self.setUp()
                    self.routes = {}
                    res, calls = self.run_installer(
                        app, AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=bad_ver
                    )
                    self.assertNotEqual(res.returncode, 0)
                    self.assertEqual(self.curl_urls(calls), [])

            # Invalid AF_UPDATE_CHANNEL -> fail closed before apt/curl
            with self.subTest(app=app, case="bad_channel"):
                self.setUp()
                self.routes = {}
                res, calls = self.run_installer(app, AF_UPDATE_CHANNEL="beta")
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("Invalid AF_UPDATE_CHANNEL", res.stderr)
                self.assertEqual(calls, [])

            # Binary version mismatch on nightly -> fail closed (verifies Lidarr too)
            with self.subTest(app=app, case="binary_version_mismatch"):
                self.setUp()
                tar_path, sha = self.make_tarball(app, "wrong-bin", spec["stable_ver"])
                asset, dl_url = self.asset_entry(app, "develop", spec["nightly_ver"], sha=sha)
                self.routes = {
                    f"https://api.github.com/repos/{spec['repo']}/releases/tags/v{spec['nightly_ver']}": {
                        "json": {
                            "tag_name": f"v{spec['nightly_ver']}",
                            "draft": False,
                            "prerelease": True,
                            "assets": [asset],
                        }
                    },
                    dl_url: {"file": str(tar_path)},
                }
                res, _ = self.run_installer(
                    app, AF_UPDATE_CHANNEL="nightly", AF_TARGET_VERSION=spec["nightly_ver"]
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse((self.root / f"install/.{app}.lock").exists())


if __name__ == "__main__":
    unittest.main()
