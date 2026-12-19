#!/usr/bin/env python3
"""Update-channel (Stable / Nightly) installer tests for Nextcloud."""

import hashlib
import io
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
from installer_test_helpers import ROOT, installer_common_functions

REBASE_PREFIXES = (
    "/opt",
    "/var",
    "/etc",
    "/usr/local",
    "/usr/bin/php",
    "/usr/sbin/php-fpm",
    "/run",
    "/install",
    "/tmp",
)
REBASE_PATTERN = re.compile(
    r"(?<![\w/.-])("
    + "|".join(re.escape(prefix) for prefix in REBASE_PREFIXES)
    + r")(?=/|[^\w.-]|$)"
)


def rebase(source: str, root: Path) -> str:
    return REBASE_PATTERN.sub(lambda m: str(root) + m.group(0), source)


def make_nextcloud_zip(version_php: str) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as zf:
        zf.writestr("nextcloud/occ", "#!/usr/bin/env php\n<?php\n")
        zf.writestr("nextcloud/version.php", version_php)
        zf.writestr("nextcloud/config/config.sample.php", "<?php\n")
    return buf.getvalue()


def render_version_php(oc_version: tuple[int, ...], version_string: str, upgrade_from: tuple[str, ...]) -> str:
    nums = ", ".join(str(x) for x in oc_version)
    allowed = "\n".join(f"\t\t'{mm}' => true," for mm in upgrade_from)
    return (
        "<?php\n"
        f"$OC_Version = [{nums}];\n"
        f"$OC_VersionString = '{version_string}';\n"
        "$OC_VersionCanBeUpgradedFrom = [\n"
        "\t'nextcloud' => [\n"
        f"{allowed}\n"
        "\t],\n"
        "\t'owncloud' => [\n"
        "\t\t'10.15' => true,\n"
        "\t],\n"
        "];\n"
    )


MOCK_BIN = r'''#!/usr/bin/env python3
import json
import os
import pathlib
import shutil
import sys

root = pathlib.Path(os.environ["AF_NC_TEST_ROOT"])
cmd = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([cmd, *args]) + "\n")

if cmd == "curl":
    url = next((a for a in reversed(args) if a.startswith("http://") or a.startswith("https://")), "")
    out = args[args.index("-o") + 1] if "-o" in args else None

    if "api.github.com/repos/nextcloud-releases/server/releases" in url:
        payload = os.environ.get("MOCK_GH_RELEASES_JSON", "[]") if "page=1" in url else "[]"
        if out:
            pathlib.Path(out).write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        sys.exit(0)

    if url.endswith(".zip.sha256"):
        if os.environ.get("MOCK_MISSING_DIGEST") == "1":
            sys.exit(22)
        sha = os.environ.get("MOCK_ZIP_SHA256", "")
        base = url.rsplit("/", 1)[1].removesuffix(".sha256")
        text = f"{sha}  {base}\n{'a'*64}  {base.removesuffix('.zip')}.metadata\n"
        if out:
            pathlib.Path(out).write_text(text, encoding="utf-8")
        else:
            sys.stdout.write(text)
        sys.exit(0)

    if "download.nextcloud.com/server/" in url and url.endswith(".zip"):
        src_zip = root / "fixture-nextcloud.zip"
        if out:
            shutil.copyfile(src_zip, out)
        else:
            sys.stdout.buffer.write(src_zip.read_bytes())
        sys.exit(0)

    sys.exit(22)

if cmd == "sudo":
    if "maintenance:install" in args:
        cfg = root / "var/www/nextcloud/config/config.php"
        cfg.parent.mkdir(parents=True, exist_ok=True)
        db_pass = os.environ.get("AF_NEXTCLOUD_DB_PASS", "fixture-pass")
        data_dir = str(root / "var/lib/nextcloud/data")
        cfg.write_text(
            "<?php $CONFIG = [\n"
            "  'dbtype' => 'mysql',\n"
            "  'dbname' => 'nextcloud',\n"
            "  'dbhost' => 'localhost',\n"
            "  'dbuser' => 'nextclouduser',\n"
            f"  'dbpassword' => '{db_pass}',\n"
            f"  'datadirectory' => '{data_dir}',\n"
            "];\n",
            encoding="utf-8",
        )
    sys.exit(0)

if cmd == "mysql":
    if "-Nse" in args:
        sys.exit(0)
    sys.exit(0)

if cmd == "mysqldump":
    sys.stdout.write("-- fixture dump\n")
    sys.exit(0)

if cmd == "openssl":
    sys.stdout.write("0123456789abcdef0123456789abcdef\n")
    sys.exit(0)

if cmd == "hostname":
    sys.stdout.write("127.0.0.1\n" if "-I" in args else "test-host.local\n")
    sys.exit(0)

if cmd == "systemctl":
    sys.exit(0)

if cmd in ("apt-get", "apt-cache", "chown", "a2enmod", "a2ensite", "a2dissite", "apache2ctl", "install", "sleep"):
    sys.exit(0)

raise RuntimeError(f"Unexpected mock command: {cmd} {args}")
'''


class NextcloudUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-nc-chan-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "opt/AetherFlow/logs",
            "var/log/aetherflow",
            "var/www",
            "var/lib/nextcloud/data",
            "var/backups/aetherflow-recovery",
            "etc/apache2/sites-available",
            "etc/apache2/sites-enabled",
            "etc/apache2/conf-available",
            "etc/apache2/conf-enabled",
            "install",
            "tmp",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        (self.root / "var/backups/aetherflow-recovery").chmod(0o700)

        common = self.root / "opt/AetherFlow/packages/common.sh"
        common.write_text(
            f'''set -euo pipefail
MASTER_USER=operator
MASTER_PASS="fixture-pass"
require_root() {{ :; }}
command_exists() {{ command -v "$1" >/dev/null 2>&1; }}
load_master_credentials() {{ :; }}
log_info() {{ printf '%s\\n' "$*" >> "$LOGFILE"; }}
log_error() {{ printf '%s\\n' "$*" >&2; }}
print_error() {{ printf '%s\\n' "$*" >&2; }}
print_warn() {{ printf '%s\\n' "$*" >&2; }}
report_progress() {{ :; }}
get_base_domain() {{ :; }}
configure_apache_app_listener() {{ :; }}
apache_app_enter_maintenance() {{ :; }}
apache_app_quiesce_for_rollback() {{ :; }}
apache_app_activate_vhost() {{ :; }}
apache_app_resume_after_rollback() {{ :; }}
wait_for_apache_app_ready() {{ :; }}
backup_configured_database() {{ mkdir -p "$1"; touch "$1/.af-database-ready"; }}
restore_configured_database() {{ :; }}
nextcloud_database_ownership() {{ :; }}
write_lock() {{ touch "{self.root}/install/.$1.lock"; }}
'''
            + rebase(
                installer_common_functions(
                    "github_latest_tag",
                    "af_extract_zip_archive",
                    "read_app_database_config",
                    "replace_app_tree",
                    "write_config_file",
                ),
                self.root,
            ),
            encoding="utf-8",
        )

        for name in (
            "apt-get", "apt-cache", "chown", "curl", "sudo", "mysql", "mysqldump",
            "openssl", "hostname", "systemctl", "a2enmod", "a2ensite", "a2dissite",
            "apache2ctl", "sleep",
        ):
            p = self.root / "mock-bin" / name
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        src = (ROOT / "packages/package/install/installpackage-nextcloud").read_text(encoding="utf-8")
        self.script = self.root / "installpackage-nextcloud.sh"
        self.script.write_text(rebase(src, self.root), encoding="utf-8")

    def stage_zip(self, version_php: str) -> str:
        blob = make_nextcloud_zip(version_php)
        (self.root / "fixture-nextcloud.zip").write_bytes(blob)
        return hashlib.sha256(blob).hexdigest()

    def seed_existing_install(self, version_php: str, receipt: str):
        nc_dir = self.root / "var/www/nextcloud"
        (nc_dir / "config").mkdir(parents=True, exist_ok=True)
        (nc_dir / "occ").write_text("#!/usr/bin/env php\n", encoding="utf-8")
        (nc_dir / "version.php").write_text(version_php, encoding="utf-8")
        (nc_dir / ".af-version").write_text(receipt + "\n", encoding="utf-8")
        data_dir = str(self.root / "var/lib/nextcloud/data")
        (nc_dir / "config/config.php").write_text(
            "<?php $CONFIG = [\n"
            "  'dbtype' => 'mysql',\n"
            "  'dbname' => 'nextcloud',\n"
            "  'dbhost' => 'localhost',\n"
            "  'dbuser' => 'nextclouduser',\n"
            "  'dbpassword' => 'fixture-pass',\n"
            f"  'datadirectory' => '{data_dir}',\n"
            "];\n",
            encoding="utf-8",
        )

    def run_installer(self, **extra_env):
        env = {
            k: v
            for k, v in os.environ.items()
            if k
            not in (
                "AF_UPDATE_CHANNEL",
                "AF_CHANNEL_SWITCH",
                "AF_VERSION_SCHEME",
                "AF_TARGET_VERSION",
                "AF_ALLOW_DOWNGRADE",
                "AF_GITHUB_TOKEN",
                "GITHUB_TOKEN",
            )
        }
        env.update(
            {
                "PATH": f"{self.root}/mock-bin:/usr/bin:/bin",
                "TMPDIR": str(self.root / "tmp"),
                "AF_NC_TEST_ROOT": str(self.root),
                "TEST_ROOT": str(self.root),
                "AETHERFLOW_FS_ROOT": str(self.root),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
            }
        )
        for k, v in extra_env.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        return subprocess.run(
            ["bash", str(self.script)],
            env=env,
            text=True,
            capture_output=True,
            timeout=25,
        )

    def read_commands(self):
        p = self.root / "commands.jsonl"
        if not p.exists():
            return []
        return [json.loads(line) for line in p.read_text(encoding="utf-8").splitlines()]

    def test_stable_unchanged_and_syncs_occ_updater_to_stable(self):
        vphp = render_version_php((35, 0, 4, 3), "35.0.4", ("34.0", "35.0"))
        sha = self.stage_zip(vphp)
        res = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_TARGET_VERSION="35.0.4",
            MOCK_ZIP_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "var/www/nextcloud/.af-version").read_text(encoding="utf-8").strip(), "35.0.4")
        cmds = self.read_commands()
        urls = [a for c in cmds if c[0] == "curl" for a in c[1:] if a.startswith("https://")]
        self.assertIn("https://download.nextcloud.com/server/releases/nextcloud-35.0.4.zip", urls)
        occ_cmds = [" ".join(c) for c in cmds if c[0] == "sudo" and "config:system:set" in c]
        self.assertTrue(any("updater.release.channel --value=stable" in c for c in occ_cmds), occ_cmds)
        self.assertTrue(any("updatechecker --type=boolean --value=false" in c for c in occ_cmds), occ_cmds)

    def test_nightly_with_target_version_routes_to_prereleases_normalizes_receipt_and_syncs_beta(self):
        vphp = render_version_php((35, 0, 4, 2), "35.0.4 RC3", ("34.0", "35.0"))
        sha = self.stage_zip(vphp)
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="35.0.4rc3",
            MOCK_ZIP_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "var/www/nextcloud/.af-version").read_text(encoding="utf-8").strip(), "35.0.4rc3")
        cmds = self.read_commands()
        urls = [a for c in cmds if c[0] == "curl" for a in c[1:] if a.startswith("https://")]
        self.assertIn("https://download.nextcloud.com/server/prereleases/nextcloud-35.0.4rc3.zip", urls)
        occ_cmds = [" ".join(c) for c in cmds if c[0] == "sudo" and "config:system:set" in c]
        self.assertTrue(any("updater.release.channel --value=beta" in c for c in occ_cmds), occ_cmds)
        self.assertTrue(any("updatechecker --type=boolean --value=false" in c for c in occ_cmds), occ_cmds)

    def test_nightly_without_target_version_discovers_highest_pep440_release(self):
        vphp = render_version_php((36, 0, 0, 1), "36.0.0 beta 1", ("35.0", "36.0"))
        sha = self.stage_zip(vphp)
        releases = [
            {"tag_name": "v35.0.4", "draft": False, "prerelease": False},
            {"tag_name": "v35.0.4rc3", "draft": False, "prerelease": True},
            {"tag_name": "v36.0.0beta1", "draft": False, "prerelease": True},
            {"tag_name": "v36.0.0rc1", "draft": True, "prerelease": True},
        ]
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            MOCK_GH_RELEASES_JSON=json.dumps(releases),
            MOCK_ZIP_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "var/www/nextcloud/.af-version").read_text(encoding="utf-8").strip(), "36.0.0beta1")
        cmds = self.read_commands()
        urls = [a for c in cmds if c[0] == "curl" for a in c[1:] if a.startswith("https://")]
        self.assertIn("https://download.nextcloud.com/server/prereleases/nextcloud-36.0.0beta1.zip", urls)

    def test_channel_switch_rc_to_final_succeeds_and_syncs_channel_to_stable(self):
        old_vphp = render_version_php((35, 0, 4, 2), "35.0.4 RC3", ("34.0", "35.0"))
        new_vphp = render_version_php((35, 0, 4, 3), "35.0.4", ("34.0", "35.0"))
        self.seed_existing_install(old_vphp, "35.0.4rc3")
        sha = self.stage_zip(new_vphp)
        res = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="35.0.4",
            MOCK_ZIP_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "var/www/nextcloud/.af-version").read_text(encoding="utf-8").strip(), "35.0.4")
        self.assertIn("Channel switch", res.stderr)
        occ_cmds = [" ".join(c) for c in self.read_commands() if c[0] == "sudo" and "config:system:set" in c]
        self.assertTrue(any("updater.release.channel --value=stable" in c for c in occ_cmds), occ_cmds)

    def test_preflight_refuses_downgrade_and_major_skip_before_cutover(self):
        # 1. Downgrade: 35.0.4 -> 35.0.4rc3 refused even with AF_CHANNEL_SWITCH=1
        old_vphp = render_version_php((35, 0, 4, 3), "35.0.4", ("34.0", "35.0"))
        rc_vphp = render_version_php((35, 0, 4, 2), "35.0.4 RC3", ("34.0", "35.0"))
        self.seed_existing_install(old_vphp, "35.0.4")
        sha_rc = self.stage_zip(rc_vphp)
        res_down = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="35.0.4rc3",
            MOCK_ZIP_SHA256=sha_rc,
        )
        self.assertNotEqual(res_down.returncode, 0)
        self.assertIn("downgrade", res_down.stderr.lower())
        # Live version.php untouched (no occ upgrade run)
        self.assertIn("35.0.4'", (self.root / "var/www/nextcloud/version.php").read_text(encoding="utf-8"))
        self.assertFalse(any(c[0] == "sudo" and "upgrade" in c for c in self.read_commands()))

        # 2. Major-version skip: 33.0.12 -> 35.0.4rc3 refused before maintenance
        v33_php = render_version_php((33, 0, 12, 1), "33.0.12", ("32.0", "33.0"))
        self.seed_existing_install(v33_php, "33.0.12")
        res_skip = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="35.0.4rc3",
            MOCK_ZIP_SHA256=sha_rc,
        )
        self.assertNotEqual(res_skip.returncode, 0)
        self.assertIn("major-version skip", res_skip.stderr.lower())
        self.assertIn("33.0.12", (self.root / "var/www/nextcloud/version.php").read_text(encoding="utf-8"))

    def test_nightly_fails_closed_on_missing_digest_or_bad_version(self):
        vphp = render_version_php((35, 0, 4, 2), "35.0.4 RC3", ("34.0", "35.0"))
        self.stage_zip(vphp)
        res_missing = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="35.0.4rc3",
            MOCK_MISSING_DIGEST="1",
        )
        self.assertNotEqual(res_missing.returncode, 0)
        log_path = self.root / "var/log/aetherflow/install-nextcloud.log"
        combined = res_missing.stderr + (log_path.read_text(encoding="utf-8") if log_path.exists() else "")
        self.assertIn("SHA-256", combined)

        res_mismatch = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="pep440",
            AF_TARGET_VERSION="35.0.4rc3",
            MOCK_ZIP_SHA256="0" * 64,
        )
        self.assertNotEqual(res_mismatch.returncode, 0)
        combined = res_mismatch.stderr + (log_path.read_text(encoding="utf-8") if log_path.exists() else "")
        self.assertIn("mismatch", combined.lower())

        for bad_ver in ("latest", "35.0.4-rc3", "36.0.0 dev", "35.0.4;id"):
            with self.subTest(bad_ver=bad_ver):
                res_bad = self.run_installer(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="pep440",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res_bad.returncode, 0)

        res_bad_chan = self.run_installer(AF_UPDATE_CHANNEL="daily")
        self.assertNotEqual(res_bad_chan.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", res_bad_chan.stderr)


if __name__ == "__main__":
    unittest.main()
