#!/usr/bin/env python3
"""Update-channel (Stable / Nightly) installer tests for Uptime Kuma."""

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

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, installer_common_functions

REBASE_PREFIXES = (
    "/opt",
    "/var",
    "/etc",
    "/usr/local",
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


def build_dist_tarball() -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        body = b"<!doctype html><title>Uptime Kuma</title>\n"
        info = tarfile.TarInfo("dist/index.html")
        info.size = len(body)
        info.mode = 0o644
        tf.addfile(info, io.BytesIO(body))
    return buf.getvalue()


MOCK_BIN = r'''#!/usr/bin/env python3
import json
import os
import pathlib
import shutil
import sys

root = pathlib.Path(os.environ["AF_UK_TEST_ROOT"])
cmd = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([cmd, *args]) + "\n")

if cmd == "git":
    tags = json.loads(os.environ.get("MOCK_GIT_TAGS", "{}"))
    if args and args[0] == "ls-remote":
        for tag, sha in tags.items():
            print(f"{sha}\trefs/tags/{tag}")
        sys.exit(0)
    if args and args[0] == "clone":
        branch = args[args.index("--branch") + 1] if "--branch" in args else os.environ.get("MOCK_DEFAULT_TAG", "2.5.13")
        dest = pathlib.Path(args[-1])
        dest.mkdir(parents=True, exist_ok=True)
        (dest / ".git").mkdir(exist_ok=True)
        (dest / ".mock-tag").write_text(branch, encoding="utf-8")
        (dest / "server").mkdir(exist_ok=True)
        srv = dest / "server/server.js"
        srv.write_text("#!/usr/bin/env node\nconsole.log('ok');\n", encoding="utf-8")
        srv.chmod(0o755)
        pkg_map = json.loads(os.environ.get("MOCK_PACKAGE_JSON_BY_TAG", "{}"))
        pkg = pkg_map.get(branch) or {
            "name": "uptime-kuma",
            "version": branch.lstrip("v"),
            "engines": {"node": ">= 20.4.0"},
            "scripts": {"setup": "npm ci", "start-server": "node server/server.js"},
        }
        (dest / "package.json").write_text(json.dumps(pkg), encoding="utf-8")
        sys.exit(0)
    if "-C" in args:
        repo_dir = pathlib.Path(args[args.index("-C") + 1])
        sub_args = args[args.index("-C") + 2:]
        if sub_args and sub_args[0] == "rev-parse":
            tag = (repo_dir / ".mock-tag").read_text(encoding="utf-8").strip()
            print(tags.get(tag, "4226a7c4250144b29e240dfc9a68521b7b9a86d0"))
            sys.exit(0)
        if sub_args and sub_args[0] in ("checkout", "fetch"):
            sys.exit(0)
    sys.exit(0)

if cmd == "curl":
    url = next((a for a in reversed(args) if a.startswith("http://") or a.startswith("https://")), "")
    out = args[args.index("-o") + 1] if "-o" in args else None
    if "api.github.com/repos/louislam/uptime-kuma/releases/tags/" in url:
        tag = url.rsplit("/tags/", 1)[1]
        if os.environ.get("MOCK_MISSING_DIST_DIGEST") == "1":
            rel = {
                "tag_name": tag,
                "draft": False,
                "assets": [
                    {
                        "name": "dist.tar.gz",
                        "browser_download_url": f"https://github.com/louislam/uptime-kuma/releases/download/{tag}/dist.tar.gz",
                    }
                ],
            }
        else:
            sha = os.environ.get("MOCK_DIST_SHA256", "")
            rel = {
                "tag_name": tag,
                "draft": False,
                "assets": [
                    {
                        "name": "dist.tar.gz",
                        "browser_download_url": f"https://github.com/louislam/uptime-kuma/releases/download/{tag}/dist.tar.gz",
                        "digest": f"sha256:{sha}",
                    }
                ],
            }
        payload = json.dumps(rel)
        if out:
            pathlib.Path(out).write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        sys.exit(0)

    if "github.com/louislam/uptime-kuma/releases/download/" in url and url.endswith("/dist.tar.gz"):
        src_tar = root / "fixture-dist.tar.gz"
        if out:
            shutil.copyfile(src_tar, out)
        else:
            sys.stdout.buffer.write(src_tar.read_bytes())
        sys.exit(0)

    sys.exit(22)

if cmd == "npm":
    sys.exit(0)

if cmd == "node":
    print("v20.18.0")
    sys.exit(0)

if cmd == "systemctl":
    sub = args[0] if args else ""
    units = [a.removesuffix(".service") for a in args[1:] if not a.startswith("-")]
    if sub == "is-active":
        active = all((root / f"active-{u}").exists() for u in units)
        sys.exit(0 if active else 3)
    if sub == "is-enabled":
        enabled = all((root / f"enabled-{u}").exists() for u in units)
        sys.exit(0 if enabled else 1)
    if sub == "show":
        unit = units[0] if units else ""
        active = (root / f"active-{unit}").exists()
        print("LoadState=loaded")
        print("ActiveState=" + ("active" if active else "inactive"))
        print("MainPID=" + ("1234" if active else "0"))
        sys.exit(0)
    if sub == "stop":
        for u in units:
            (root / f"active-{u}").unlink(missing_ok=True)
        sys.exit(0)
    if sub in ("start", "restart"):
        for u in units:
            (root / f"active-{u}").touch()
        sys.exit(0)
    if sub == "enable":
        for u in units:
            (root / f"enabled-{u}").touch()
            if "--now" in args:
                (root / f"active-{u}").touch()
        sys.exit(0)
    sys.exit(0)

if cmd in ("apt-get", "chown", "id", "useradd", "sleep"):
    sys.exit(0)

raise RuntimeError(f"Unexpected mock command: {cmd} {args}")
'''


class UptimeKumaUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-uk-chan-")
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "var/log/aetherflow",
            "etc/systemd/system",
            "install",
            "tmp",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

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
ensure_node() {{ printf '["ensure_node", "%s"]\\n' "$1" >> "{self.root}/commands.jsonl"; }}
install_private_node_runtime() {{
    printf '["install_private_node_runtime", "%s", "%s"]\\n' "$1" "$2" >> "{self.root}/commands.jsonl"
    mkdir -p "$2/bin"
    printf '#!/bin/sh\\necho v%s.15.0\\n' "$1" > "$2/bin/node"
    cat > "$2/bin/npm" <<'NPM_STUB_EOF'
#!/bin/sh
printf '["private_npm", "%s"]\n' "$*" >> "__COMMANDS_LOG__"
NPM_STUB_EOF
    sed -i "s|__COMMANDS_LOG__|{self.root}/commands.jsonl|g" "$2/bin/npm"
    chmod 0755 "$2/bin/node" "$2/bin/npm"
    printf '%s\\n' "$1" > "$2/.af-node-major"
}}
finish_app_archive_update() {{
    rm -f "$AF_ARCHIVE_BACKUP/.af-archive-pending"
    rm -rf -- "$AF_ARCHIVE_BACKUP/release"
}}
write_lock() {{ touch "{self.root}/install/.$1.lock"; INSTALL_COMMITTED=true; [[ -z "${{AF_ARCHIVE_BACKUP:-}}" ]] || rm -f "$AF_ARCHIVE_BACKUP/.af-archive-pending"; }}
'''
            + rebase(
                installer_common_functions(
                    "node_build",
                    "git_stage_exact_revision",
                    "af_archive_state_paths_nofollow_ok",
                    "stage_app_archive",
                    "rollback_app_archive_update",
                    "af_validate_tar_archive",
                ),
                self.root,
            )
            + "\nwait_for_service_ready() { :; }\n",
            encoding="utf-8",
        )

        for name in ("apt-get", "chown", "id", "useradd", "git", "curl", "npm", "node", "systemctl", "sleep"):
            p = self.root / "mock-bin" / name
            p.write_text(MOCK_BIN, encoding="utf-8")
            p.chmod(0o755)

        src = (ROOT / "packages/package/install/installpackage-uptimekuma").read_text(encoding="utf-8")
        self.script = self.root / "installpackage-uptimekuma.sh"
        self.script.write_text(rebase(src, self.root), encoding="utf-8")

        self.tags = {
            "2.5.13": "949f45d0deb5a2d16631e8b4cf1c3e0ac25a8b05",
            "3.0.0-beta.3": "485a67345a106c623247fe2d50231a695ecdf4b7",
            "3.0.0-beta.4": "4226a7c4250144b29e240dfc9a68521b7b9a86d0",
            "untagged-9c9c4bad7e97b336625d": "4226a7c4250144b29e240dfc9a68521b7b9a86d0",
        }
        self.pkg_by_tag = {
            "2.5.13": {
                "name": "uptime-kuma",
                "version": "2.5.13",
                "engines": {"node": ">= 20.4.0"},
                "scripts": {
                    "setup": "git checkout 2.5.13 && npm ci --omit dev --no-audit && npm run download-dist",
                    "start-server": "node server/server.js",
                },
            },
            "3.0.0-beta.4": {
                "name": "uptime-kuma",
                "version": "3.0.0-beta.4",
                "engines": {"node": ">= 26.2.0"},
                "scripts": {
                    "setup": "git checkout 2.5.12 && npm ci --omit dev --no-audit && npm run download-dist",
                    "start-server": "node --import=tsx server/server.js",
                },
            },
            "3.0.0": {
                "name": "uptime-kuma",
                "version": "3.0.0",
                "engines": {"node": ">= 26.2.0"},
                "scripts": {
                    "setup": "git checkout 3.0.0 && npm ci --omit dev --no-audit && npm run download-dist",
                    "start-server": "node --import=tsx server/server.js",
                },
            },
        }

    def stage_dist(self) -> str:
        blob = build_dist_tarball()
        (self.root / "fixture-dist.tar.gz").write_bytes(blob)
        return hashlib.sha256(blob).hexdigest()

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
                "AF_UK_TEST_ROOT": str(self.root),
                "MOCK_GIT_TAGS": json.dumps(self.tags),
                "MOCK_PACKAGE_JSON_BY_TAG": json.dumps(self.pkg_by_tag),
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

    def test_stable_2x_unchanged(self):
        res = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_TARGET_VERSION="2.5.13",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/uptime-kuma/.af-version").read_text(encoding="utf-8").strip(), "2.5.13")
        cmds = self.read_commands()
        self.assertIn(["ensure_node", "20"], cmds)
        self.assertIn(["npm", "run", "setup"], cmds)
        self.assertFalse(any(c[0] == "install_private_node_runtime" for c in cmds))
        unit = (self.root / "etc/systemd/system/uptime-kuma.service").read_text(encoding="utf-8")
        self.assertNotIn("--import=tsx", unit)
        self.assertNotIn(".runtime/bin/node", unit)
        self.assertIn("server/server.js --port=3004", unit)

    def test_nightly_with_target_version_uses_private_node26_npm_ci_verified_dist_and_tsx(self):
        sha = self.stage_dist()
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="3.0.0-beta.4",
            MOCK_DIST_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/uptime-kuma/.af-version").read_text(encoding="utf-8").strip(), "3.0.0-beta.4")
        self.assertTrue((self.root / "opt/uptime-kuma/dist/index.html").is_file())
        self.assertTrue((self.root / "opt/uptime-kuma/.runtime/bin/node").is_file())
        cmds = self.read_commands()
        self.assertTrue(any(c[0] == "install_private_node_runtime" and c[1] == "26" for c in cmds), cmds)
        self.assertTrue(any(c[0] == "private_npm" and "ci --omit=dev --no-audit" in c[1] for c in cmds), cmds)
        self.assertFalse(any(c[0] == "npm" and "setup" in c for c in cmds), cmds)
        unit = (self.root / "etc/systemd/system/uptime-kuma.service").read_text(encoding="utf-8")
        self.assertIn(f"ExecStart={self.root}/opt/uptime-kuma/.runtime/bin/node --import=tsx server/server.js --port=3004", unit)

    def test_nightly_without_target_version_discovers_highest_beta_ignoring_untagged(self):
        sha = self.stage_dist()
        res = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            MOCK_DIST_SHA256=sha,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/uptime-kuma/.af-version").read_text(encoding="utf-8").strip(), "3.0.0-beta.4")

    def test_channel_switch_receipt_from_beta_to_3_0_0_final(self):
        (self.root / "opt/uptime-kuma").mkdir(parents=True, exist_ok=True)
        (self.root / "opt/uptime-kuma/.af-version").write_text("3.0.0-beta.4\n", encoding="utf-8")
        self.tags["3.0.0"] = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        res = self.run_installer(
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="3.0.0",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "opt/uptime-kuma/.af-version").read_text(encoding="utf-8").strip(), "3.0.0")
        self.assertIn("Channel switch", res.stderr)

        # Downgrade 3.0.0 -> 3.0.0-beta.4 without AF_CHANNEL_SWITCH is refused
        sha = self.stage_dist()
        res_down = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="0",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="3.0.0-beta.4",
            MOCK_DIST_SHA256=sha,
        )
        self.assertNotEqual(res_down.returncode, 0)
        self.assertIn("Refusing to downgrade", res_down.stderr)

    def test_nightly_fails_closed_on_missing_or_mismatched_dist_digest_and_bad_version(self):
        self.stage_dist()
        res_missing = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="3.0.0-beta.4",
            MOCK_MISSING_DIST_DIGEST="1",
        )
        self.assertNotEqual(res_missing.returncode, 0)
        self.assertIn("SHA-256", res_missing.stderr)

        res_mismatch = self.run_installer(
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION="3.0.0-beta.4",
            MOCK_DIST_SHA256="0" * 64,
        )
        self.assertNotEqual(res_mismatch.returncode, 0)
        log_path = self.root / "var/log/aetherflow/install-uptimekuma.log"
        combined = res_mismatch.stderr + (log_path.read_text(encoding="utf-8") if log_path.exists() else "")
        self.assertIn("mismatch", combined.lower())

        for bad_ver in ("latest", "untagged-9c9c4bad7e97b336625d", "3.0.0;id", "../evil"):
            with self.subTest(bad_ver=bad_ver):
                res_bad = self.run_installer(
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res_bad.returncode, 0)

        res_bad_chan = self.run_installer(AF_UPDATE_CHANNEL="edge")
        self.assertNotEqual(res_bad_chan.returncode, 0)
        self.assertIn("Invalid AF_UPDATE_CHANNEL", res_bad_chan.stderr)


if __name__ == "__main__":
    unittest.main()
