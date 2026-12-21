#!/usr/bin/env python3
"""Hermetic mocked update-channel tests for Actual Budget (Stable / Nightly npm dist-tag)."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_actualbudget_installer as ab_base  # noqa: E402
from installer_test_helpers import replace_paths_once, stage_common_sh_into  # noqa: E402


ROOT = Path(__file__).resolve().parents[1]
INSTALLER_SRC = ROOT / "packages/package/install/installpackage-actualbudget"

STABLE_VER = "26.12.0"
NIGHTLY_OLDER = "27.1.0-nightly.20261220"
NIGHTLY_NEW = "27.1.0-nightly.20261221"
STABLE_PROMOTED = "27.1.0"

DIST_TAGS_URL = "https://registry.npmjs.org/-/package/@actual-app%2Fsync-server/dist-tags"
PACKUMENT_URL = "https://registry.npmjs.org/@actual-app/sync-server"


CHANNEL_CURL_PY = r'''#!/usr/bin/python3
import json
from pathlib import Path
import re
import sys

ROOT = Path("__TEST_ROOT__")
STATE = ROOT / "state"
args = sys.argv[1:]
with (ROOT / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write("curl " + " ".join(args) + "\n")

out_path = None
write_out = None
data_binary = None
config_file = None
max_filesize = None
url = None

i = 0
while i < len(args):
    a = args[i]
    if a in ("-o", "--output"):
        out_path = Path(args[i + 1])
        i += 2
    elif a in ("-w", "--write-out"):
        write_out = args[i + 1]
        i += 2
    elif a == "--data-binary":
        data_binary = args[i + 1]
        i += 2
    elif a in ("-K", "--config"):
        config_file = args[i + 1]
        i += 2
    elif a == "--max-filesize":
        max_filesize = int(args[i + 1], 10)
        i += 2
    elif a in ("-H", "-X", "--proto", "--proto-redir", "--retry", "--retry-max-time", "--connect-timeout", "--max-time", "--noproxy"):
        i += 2
    elif a.startswith("http://") or a.startswith("https://"):
        url = a
        i += 1
    else:
        i += 1

def emit(body_bytes: bytes, status: int = 200):
    if max_filesize is not None and len(body_bytes) > max_filesize:
        sys.stderr.write("curl: (63) Maximum file size exceeded\n")
        sys.exit(63)
    if out_path is not None:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_bytes(body_bytes)
    else:
        sys.stdout.buffer.write(body_bytes)
    if write_out == "%{http_code}":
        sys.stdout.write(str(status))

if not url:
    sys.exit(2)

with (STATE / "curl_urls.log").open("a", encoding="utf-8") as fh:
    fh.write(url + "\n")

# Node.js private runtime fetches
m_sha = re.match(r"^https://nodejs\.org/dist/latest-v(\d+)\.x/SHASUMS256\.txt$", url)
if m_sha:
    maj = m_sha.group(1)
    p = STATE / f"node_v{maj}_SHASUMS256.txt"
    if not p.is_file():
        p = STATE / "node_SHASUMS256.txt"
    emit(p.read_bytes(), 200)
    sys.exit(0)

m_tar = re.match(r"^https://nodejs\.org/dist/latest-v(\d+)\.x/node-v\1\.", url)
if m_tar:
    maj = m_tar.group(1)
    p = STATE / f"node_v{maj}.tar.xz"
    if not p.is_file():
        p = STATE / "node.tar.xz"
    emit(p.read_bytes(), 200)
    sys.exit(0)

reg = json.loads((STATE / "registry_fixture.json").read_text(encoding="utf-8"))

# npm dist-tags endpoint
if url == "https://registry.npmjs.org/-/package/@actual-app%2Fsync-server/dist-tags":
    if reg.get("fail_dist_tags"):
        sys.exit(22)
    raw_dt = reg.get("dist_tags_raw")
    if raw_dt is not None:
        emit(raw_dt.encode("utf-8"), 200)
    else:
        emit(json.dumps(reg["dist_tags"]).encode("utf-8"), 200)
    sys.exit(0)

# npm packument
if url == "https://registry.npmjs.org/@actual-app/sync-server":
    if reg.get("fail_packument"):
        sys.exit(22)
    emit(json.dumps({"name": "@actual-app/sync-server", "time": reg["time"]}).encode("utf-8"), 200)
    sys.exit(0)

# npm tarballs (also serve @evil/sync-server so untrusted-URL tests prove the pin refuses it)
if url.startswith("https://registry.npmjs.org/@actual-app/sync-server/-/") or url.startswith(
    "https://registry.npmjs.org/@evil/sync-server/-/"
):
    tname = url.rsplit("/", 1)[-1]
    tpath = STATE / "tarballs" / tname
    if not tpath.is_file():
        sys.exit(22)
    emit(tpath.read_bytes(), 200)
    sys.exit(0)

# npm version / tag metadata
if url.startswith("https://registry.npmjs.org/@actual-app/sync-server/"):
    req_ver = url.rsplit("/", 1)[-1]
    if req_ver == "latest":
        if reg.get("fail_latest"):
            sys.exit(22)
        req_ver = reg["dist_tags"].get("latest", "")
    versions = reg["versions"]
    if req_ver not in versions:
        sys.exit(22)
    emit(json.dumps(versions[req_ver]).encode("utf-8"), 200)
    sys.exit(0)

# Local Actual Budget HTTP endpoints
if url.endswith("/health"):
    emit(json.dumps({"status": "UP"}).encode("utf-8"), 200)
    sys.exit(0)

if url.endswith("/account/needs-bootstrap"):
    bootstrapped = (STATE / "bootstrapped").exists()
    emit(json.dumps({"status": "ok", "data": {"bootstrapped": bootstrapped}}).encode("utf-8"), 200)
    sys.exit(0)

if url.endswith("/account/bootstrap"):
    body = json.loads(sys.stdin.read())
    if not body.get("password") or (STATE / "bootstrapped").exists():
        emit(json.dumps({"status": "error", "reason": "invalid"}).encode("utf-8"), 400)
        sys.exit(0)
    db_path = ROOT / "var/lib/actualbudget/server-files/account.sqlite"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    db_path.write_bytes(b"fixture-actualbudget-account-sqlite\n")
    (STATE / "bootstrapped").write_text("1\n", encoding="utf-8")
    emit(json.dumps({"status": "ok", "data": {"token": "tok-boot"}}).encode("utf-8"), 200)
    sys.exit(0)

sys.stderr.write(f"Unhandled mock curl URL: {url}\n")
sys.exit(22)
'''


CHANNEL_FAKE_NPM_PY = r'''#!/usr/bin/python3
import json
from pathlib import Path
import sys

ROOT = Path("__TEST_ROOT__")
STATE = ROOT / "state"
args = sys.argv[1:]
with (ROOT / "commands.log").open("a", encoding="utf-8") as fh:
    fh.write("npm " + " ".join(args) + "\n")

prefix = Path(args[args.index("--prefix") + 1]) if "--prefix" in args else Path.cwd()
pkg_json = json.loads((prefix / "package.json").read_text(encoding="utf-8"))
version = pkg_json["dependencies"]["@actual-app/sync-server"]
reg = json.loads((STATE / "registry_fixture.json").read_text(encoding="utf-8"))
vmeta = reg["versions"][version]
tarball = vmeta["dist"]["tarball"]
integrity = vmeta["dist"]["integrity"]

if args and args[0] == "install" and "--package-lock-only" in args:
    lock = {
        "name": "aetherflow-actualbudget-runtime",
        "lockfileVersion": 3,
        "requires": True,
        "packages": {
            "": {
                "name": "aetherflow-actualbudget-runtime",
                "dependencies": {"@actual-app/sync-server": version},
            },
            "node_modules/@actual-app/sync-server": {
                "version": version,
                "resolved": tarball,
                "integrity": integrity,
            },
            "node_modules/better-sqlite3": {
                "version": "13.2.0",
                "resolved": "https://registry.npmjs.org/better-sqlite3/-/better-sqlite3-13.2.0.tgz",
                "integrity": "sha512-" + ("A" * 86) + "==",
            },
        },
    }
    (prefix / "package-lock.json").write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
    sys.exit(0)

if args and args[0] == "ci":
    if not (prefix / "package-lock.json").is_file():
        sys.exit(1)
    pkg_dir = prefix / "node_modules/@actual-app/sync-server"
    (pkg_dir / "build/bin").mkdir(parents=True, exist_ok=True)
    (pkg_dir / "package.json").write_text(
        json.dumps({"name": "@actual-app/sync-server", "version": version}) + "\n",
        encoding="utf-8",
    )
    (pkg_dir / "build/bin/actual-server.js").write_text("#!/usr/bin/env node\nconsole.log('actual');\n", encoding="utf-8")
    (pkg_dir / "build/app.js").write_text("export {};\n", encoding="utf-8")
    bs3_dir = prefix / "node_modules/better-sqlite3"
    bs3_dir.mkdir(parents=True, exist_ok=True)
    (bs3_dir / "package.json").write_text(
        json.dumps({"name": "better-sqlite3", "version": "13.2.0", "gypfile": False}) + "\n",
        encoding="utf-8",
    )
    sys.exit(0)

sys.exit(0)
'''


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class ActualBudgetUpdateChannelTests(unittest.TestCase):
    def setUp(self):
        temp_dir = tempfile.mkdtemp(prefix="af-actualbudget-chan-", dir="/var/tmp")
        self.addCleanup(shutil.rmtree, temp_dir, True)
        self.root = Path(temp_dir)
        self.state = self.root / "state"
        self.mock_bin = self.root / "mock-bin"
        self.proc_root = self.root / "proc"

        for rel in (
            "state",
            "mock-bin",
            "proc/net",
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/lib/aetherflow",
            "var/tmp/scratch",
            "install",
            "home",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        (self.root / "var/tmp/scratch").chmod(0o700)
        # The installers run apt-get early when the (root-mapped) system CA bundle is missing.
        ca_bundle = self.root / "etc/ssl/certs/ca-certificates.crt"
        ca_bundle.parent.mkdir(parents=True, exist_ok=True)
        ca_bundle.write_text("# test CA bundle placeholder\n", encoding="utf-8")

        pkgs_dir = self.root / "opt/AetherFlow/packages"
        stage_common_sh_into(pkgs_dir, root=ROOT)
        replacements = [
            ("/opt/AetherFlow/packages", str(pkgs_dir)),
            ("/opt/AetherFlow/current/packages", str(pkgs_dir)),
            ("/var/log/aetherflow/install", f"{self.root}/var/log/aetherflow/install"),
            ("/opt/", f"{self.root}/opt/"),
            ("/var/", f"{self.root}/var/"),
            ("/etc/", f"{self.root}/etc/"),
            ("/run/", f"{self.root}/run/"),
            ("/install", f"{self.root}/install"),
            ("/home/", f"{self.root}/home/"),
        ]
        for sh_file in [pkgs_dir / "common.sh", *(pkgs_dir / "lib").glob("*.sh")]:
            txt = replace_paths_once(sh_file.read_text(encoding="utf-8"), replacements)
            if sh_file.name == "common.sh":
                txt = txt.replace(
                    'export PATH="/usr/local/nodejs/bin:',
                    f'export PATH="{self.mock_bin}:/usr/local/nodejs/bin:',
                    1,
                )
            if sh_file.name == "logging_archives.sh":
                txt = txt.replace("require_root() {", "require_root() { return 0; }\n_orig_require_root() {", 1)
            sh_file.write_text(txt, encoding="utf-8")

        self._write_mock(
            "apt-get",
            f"#!/bin/sh\nprintf 'apt-get %s\\n' \"$*\" >> \"{self.root}/commands.log\"\nexit 0\n",
        )
        self._write_mock("sleep", "#!/bin/sh\nexit 0\n")
        self._write_mock("chown", "#!/bin/sh\nexit 0\n")
        self._write_mock(
            "useradd",
            f"#!/bin/sh\nprintf 'useradd %s\\n' \"$*\" >> \"{self.root}/commands.log\"\n"
            f"touch \"{self.state}/user_actualbudget\"\nexit 0\n",
        )
        self._write_mock(
            "id",
            f"#!/bin/sh\n"
            f"if [ \"$1\" = \"-u\" ] && [ \"$2\" = \"actualbudget\" ]; then\n"
            f"  [ -f \"{self.state}/user_actualbudget\" ] || exit 1\n"
            f"  printf '999\\n'; exit 0\n"
            f"elif [ \"$1\" = \"-g\" ] && [ \"$2\" = \"actualbudget\" ]; then\n"
            f"  [ -f \"{self.state}/user_actualbudget\" ] || exit 1\n"
            f"  printf '999\\n'; exit 0\n"
            f"elif [ \"$1\" = \"-u\" ] && [ -z \"${{2:-}}\" ]; then\n"
            f"  printf '0\\n'; exit 0\n"
            f"fi\n"
            f"exec /usr/bin/id \"$@\"\n",
        )
        self._write_mock(
            "getent",
            f"#!/bin/sh\n"
            f"if [ \"$2\" = \"actualbudget\" ]; then\n"
            f"  if [ -f \"{self.state}/user_actualbudget\" ]; then\n"
            f"    printf 'actualbudget:x:999:999::/var/lib/actualbudget:/usr/sbin/nologin\\n'\n"
            f"    exit 0\n"
            f"  fi\n"
            f"  exit 2\n"
            f"fi\n"
            f"exec /usr/bin/getent \"$@\"\n",
        )
        self._write_mock("systemctl", ab_base.SYSTEMCTL_SH.replace("__TEST_ROOT__", str(self.root)))
        self._write_mock("curl", CHANNEL_CURL_PY.replace("__TEST_ROOT__", str(self.root)))
        self._write_mock("runuser", ab_base.RUNUSER_PY.replace("__TEST_ROOT__", str(self.root)))

        self.node_arch = "arm64" if os.uname().machine in ("aarch64", "arm64") else "x64"
        self._prepare_channel_node_archive("22.24.0")
        self._configure_registry()

        header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
        (self.proc_root / "net/tcp").write_text(header, encoding="utf-8")
        (self.proc_root / "net/tcp6").write_text(header, encoding="utf-8")

        self.app_dir = self.root / "opt/actualbudget"
        self.data_dir = self.root / "var/lib/actualbudget"
        self.config_dir = self.root / "etc/actualbudget"

    def _write_mock(self, name: str, content: str):
        p = self.mock_bin / name
        p.write_text(content, encoding="utf-8")
        p.chmod(0o755)

    def _prepare_channel_node_archive(self, version: str):
        major = version.split(".")[0]
        archive_name = f"node-v{version}-linux-{self.node_arch}.tar.xz"
        node_bytes = ab_base._make_node_tar_xz(
            ab_base.FAKE_NODE_PY.replace("__TEST_ROOT__", str(self.root)).encode("utf-8"),
            CHANNEL_FAKE_NPM_PY.replace("__TEST_ROOT__", str(self.root)).encode("utf-8"),
            f"node-v{version}-linux-{self.node_arch}",
        )
        sha = hashlib.sha256(node_bytes).hexdigest()
        for fname in (f"node_v{major}.tar.xz", "node.tar.xz"):
            (self.state / fname).write_bytes(node_bytes)
        for fname in (f"node_v{major}_SHASUMS256.txt", "node_SHASUMS256.txt"):
            (self.state / fname).write_text(f"{sha}  {archive_name}\n", encoding="utf-8")

    def _make_version_entry(
        self,
        version: str,
        *,
        tarball_bytes: bytes | None = None,
        integrity: str | None = "AUTO",
        shasum: str | None = "AUTO",
        tarball_url: str | None = None,
        reported_version: str | None = None,
    ) -> dict:
        real_tgz = ab_base._make_tgz(
            {
                "package/package.json": json.dumps(
                    {"name": "@actual-app/sync-server", "version": version}
                ).encode("utf-8"),
                "package/build/bin/actual-server.js": b"#!/usr/bin/env node\nconsole.log('actual');\n",
                "package/build/app.js": b"export {};\n",
            }
        )
        served_bytes = real_tgz if tarball_bytes is None else tarball_bytes
        tar_dir = self.state / "tarballs"
        tar_dir.mkdir(parents=True, exist_ok=True)
        tar_name = f"sync-server-{version}.tgz"
        (tar_dir / tar_name).write_bytes(served_bytes)

        dist: dict = {
            "tarball": tarball_url
            if tarball_url is not None
            else f"https://registry.npmjs.org/@actual-app/sync-server/-/{tar_name}",
        }
        if integrity == "AUTO":
            dist["integrity"] = ab_base._sha512_integrity(real_tgz)
        elif integrity is not None:
            dist["integrity"] = integrity
        if shasum == "AUTO":
            dist["shasum"] = hashlib.sha1(real_tgz).hexdigest()
        elif shasum is not None:
            dist["shasum"] = shasum
        return {
            "name": "@actual-app/sync-server",
            "version": reported_version or version,
            "engines": {"node": ">=22.19.0"},
            "dist": dist,
        }

    def _configure_registry(
        self,
        *,
        latest_ver: str = STABLE_VER,
        nightly_ver: str | None = NIGHTLY_NEW,
        fail_dist_tags: bool = False,
        fail_latest: bool = False,
        dist_tags_raw: str | None = None,
        version_overrides: dict[str, dict] | None = None,
    ):
        dist_tags: dict[str, str] = {"latest": latest_ver}
        if nightly_ver is not None:
            dist_tags["nightly"] = nightly_ver
        versions: dict[str, dict] = {}
        override_keys = set(version_overrides.keys()) if version_overrides else set()
        for ver in (STABLE_VER, NIGHTLY_OLDER, NIGHTLY_NEW, STABLE_PROMOTED):
            if ver not in override_keys:
                versions[ver] = self._make_version_entry(ver)
        if version_overrides:
            versions.update(version_overrides)
        time_map = {
            STABLE_VER: "2026-12-01T17:00:33.944Z",
            NIGHTLY_OLDER: "2026-12-20T00:11:55.138Z",
            NIGHTLY_NEW: "2026-12-21T00:10:48.091Z",
            STABLE_PROMOTED: "2027-01-02T16:00:00.000Z",
        }
        for ver in versions:
            time_map.setdefault(ver, "2026-12-21T00:10:48.091Z")
        fixture = {
            "dist_tags": dist_tags,
            "versions": versions,
            "time": time_map,
            "fail_dist_tags": fail_dist_tags,
            "fail_latest": fail_latest,
            "dist_tags_raw": dist_tags_raw,
        }
        (self.state / "registry_fixture.json").write_text(json.dumps(fixture), encoding="utf-8")

    def run_install(self, **extra) -> subprocess.CompletedProcess[str]:
        replacements = [
            ("/opt/AetherFlow/current/packages/common.sh", f"{self.root}/opt/AetherFlow/packages/common.sh"),
            ("/opt/AetherFlow/packages/common.sh", f"{self.root}/opt/AetherFlow/packages/common.sh"),
            ("/var/log/aetherflow/install", f"{self.root}/var/log/aetherflow/install"),
            ("/opt/", f"{self.root}/opt/"),
            ("/var/", f"{self.root}/var/"),
            ("/etc/", f"{self.root}/etc/"),
            ("/run/", f"{self.root}/run/"),
            ("/install", f"{self.root}/install"),
        ]
        rebased = replace_paths_once(INSTALLER_SRC.read_text(encoding="utf-8"), replacements)
        script_dir = self.root / "opt/AetherFlow/packages/package/run"
        script_dir.mkdir(parents=True, exist_ok=True)
        script_path = script_dir / "installpackage-actualbudget"
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)
        env = {
            "PATH": f"{self.mock_bin}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "HOME": str(self.root / "home"),
            "LANG": "C",
            "LC_ALL": "C",
            "TMPDIR": str(self.root / "var/tmp"),
            "AF_PROC_ROOT": str(self.proc_root),
            "AF_READINESS_ATTEMPTS": "2",
            "AF_ROLLBACK_SETTLE_SECONDS": "1",
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp/scratch"),
            "AETHERFLOW_MASTER_CREDS_FILE": str(self.root / "var/lib/aetherflow/.master.creds"),
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "LOCK_DIR": str(self.root / "install"),
            "AF_CERTBOT_SYNC_BIN": str(self.root / "nonexistent-certbot-sync"),
        }
        for k, v in extra.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = v
        return subprocess.run(
            ["bash", str(script_path)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )

    def _clear_logs(self):
        (self.root / "commands.log").unlink(missing_ok=True)
        (self.state / "curl_urls.log").unlink(missing_ok=True)

    def commands_log(self) -> str:
        log = self.root / "commands.log"
        return log.read_text(encoding="utf-8") if log.exists() else ""

    def install_log(self) -> str:
        log = self.root / "var/log/aetherflow/install-actualbudget.log"
        return log.read_text(encoding="utf-8") if log.exists() else ""

    def _curl_urls(self) -> list[str]:
        p = self.state / "curl_urls.log"
        return [ln.strip() for ln in p.read_text(encoding="utf-8").splitlines() if ln.strip()] if p.is_file() else []

    def _receipt(self) -> str:
        return (self.app_dir / ".af-version").read_text(encoding="utf-8").strip()

    def _out(self, res: subprocess.CompletedProcess[str]) -> str:
        return res.stdout + res.stderr + self.install_log()

    def test_missing_ca_bundle_installs_prereqs_before_registry_lookup(self):
        """MIN-2: without the system CA bundle, apt-get runs before the HTTPS registry lookups."""
        (self.root / "etc/ssl/certs/ca-certificates.crt").unlink()
        self._clear_logs()
        res = self.run_install(AF_PASS="StablePass!1")
        self.assertEqual(res.returncode, 0, self._out(res))
        lines = self.commands_log().splitlines()
        first_apt = next(i for i, ln in enumerate(lines) if ln.startswith("apt-get "))
        first_curl = next(i for i, ln in enumerate(lines) if ln.startswith("curl "))
        self.assertLess(first_apt, first_curl, lines)
        self.assertEqual(len([ln for ln in lines if ln.startswith("apt-get update")]), 1, lines)

    def test_stable_stays_stable_and_rejects_nightly_target(self):
        self._clear_logs()
        res = self.run_install(AF_PASS="StablePass!1")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.install_log())
        self.assertEqual(self._receipt(), STABLE_VER)
        urls = self._curl_urls()
        self.assertIn("https://registry.npmjs.org/@actual-app/sync-server/latest", urls)
        self.assertNotIn(DIST_TAGS_URL, urls)

        # Explicit stable target with v-prefix pins without /latest or /dist-tags
        self._clear_logs()
        res_pin = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="stable",
            AF_TARGET_VERSION=f"v{STABLE_VER}",
        )
        self.assertEqual(res_pin.returncode, 0, res_pin.stdout + res_pin.stderr + self.install_log())
        self.assertEqual(self._receipt(), STABLE_VER)
        pin_urls = self._curl_urls()
        self.assertIn(f"https://registry.npmjs.org/@actual-app/sync-server/{STABLE_VER}", pin_urls)
        self.assertNotIn(DIST_TAGS_URL, pin_urls)

        # Stable channel rejects a nightly target version before apt-get or curl
        self._clear_logs()
        res_bad = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_TARGET_VERSION=NIGHTLY_NEW,
        )
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("stable target version", (res_bad.stdout + res_bad.stderr + self.install_log()).lower())
        self.assertEqual(self.commands_log(), "")
        self.assertEqual(self._receipt(), STABLE_VER)

    def test_nightly_resolves_npm_dist_tag_and_verifies_digests(self):
        self._clear_logs()
        res = self.run_install(
            AF_PASS="NightlyPass!1",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr + self.install_log())
        self.assertEqual(self._receipt(), NIGHTLY_NEW)
        urls = self._curl_urls()
        self.assertIn(DIST_TAGS_URL, urls)
        self.assertIn(f"https://registry.npmjs.org/@actual-app/sync-server/{NIGHTLY_NEW}", urls)
        self.assertIn(PACKUMENT_URL, urls)
        self.assertIn(f"https://registry.npmjs.org/@actual-app/sync-server/-/sync-server-{NIGHTLY_NEW}.tgz", urls)
        self.assertNotIn("https://registry.npmjs.org/@actual-app/sync-server/latest", urls)

    def test_nightly_target_version_validation_good_and_bad(self):
        # Bad nightly target versions are refused before any host change (no apt-get, curl, npm, dirs)
        bad_targets = (
            (STABLE_VER, "invalid actual budget nightly target version"),
            ("nightly", "refusing non-concrete npm target version"),
            ("latest", "refusing non-concrete npm target version"),
            ("27.1.0-beta.1", "invalid actual budget nightly target version"),
            ("27.1.0-rc.1", "invalid actual budget nightly target version"),
            ("27.1.0-nightly.0", "invalid actual budget nightly target version"),
            ("27.1.0-nightly.24", "invalid actual budget nightly target version"),
            ("27.1.0-nightly.01", "invalid actual budget nightly target version"),
            ("27.1.0-nightly.02026122", "invalid actual budget nightly target version"),
            ("27.1.0-nightly.20261221.1", "invalid actual budget nightly target version"),
            ("27.1.0-nightly.abc", "invalid actual budget nightly target version"),
            ("../evil", "invalid npm target version"),
            ("27.1.0-nightly.20261221;id", "invalid exact npm target version"),
        )
        for bad_ver, expected_err in bad_targets:
            with self.subTest(bad_ver=bad_ver):
                self._clear_logs()
                res = self.run_install(
                    AF_PASS="NightlyPass!1",
                    AF_UPDATE_CHANNEL="nightly",
                    AF_VERSION_SCHEME="semver",
                    AF_TARGET_VERSION=bad_ver,
                )
                self.assertNotEqual(res.returncode, 0, f"Expected failure for {bad_ver!r}")
                self.assertIn(
                    expected_err,
                    self._out(res).lower(),
                    f"Expected specific nightly target error for {bad_ver!r}",
                )
                self.assertEqual(self.commands_log(), "", f"Expected zero commands for {bad_ver!r}")
                self.assertFalse(self.app_dir.exists())
                self.assertFalse(self.data_dir.exists())

        # Good pinned nightly target (with v-prefix) installs directly without /dist-tags lookup
        self._clear_logs()
        res_ok = self.run_install(
            AF_PASS="NightlyPass!1",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=f"v{NIGHTLY_OLDER}",
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr + self.install_log())
        self.assertEqual(self._receipt(), NIGHTLY_OLDER)
        urls = self._curl_urls()
        self.assertNotIn(DIST_TAGS_URL, urls)
        self.assertIn(f"https://registry.npmjs.org/@actual-app/sync-server/{NIGHTLY_OLDER}", urls)

    def test_nightly_missing_or_weak_digest_and_bad_metadata_refused(self):
        # 1) Missing dist.integrity on nightly (both discovered and pinned) -> refused before apt-get/tarball/npm
        self._configure_registry(
            version_overrides={NIGHTLY_NEW: self._make_version_entry(NIGHTLY_NEW, integrity=None)}
        )
        for extra in (
            {"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"},
            {"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver", "AF_TARGET_VERSION": NIGHTLY_NEW},
        ):
            self._clear_logs()
            res = self.run_install(AF_PASS="NightlyPass!1", **extra)
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("missing or unsupported npm dist.integrity", self._out(res).lower())
            self.assertNotIn("apt-get", self.commands_log())
            self.assertNotIn("npm ", self.commands_log())
            self.assertFalse((self.app_dir / ".af-version").exists())

        # 2) Weak sha1 dist.integrity -> refused with specific error
        self._configure_registry(
            version_overrides={
                NIGHTLY_NEW: self._make_version_entry(
                    NIGHTLY_NEW, integrity="sha1-AAAAAAAAAAAAAAAAAAAAAAAAAAA="
                )
            }
        )
        self._clear_logs()
        res_weak = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_weak.returncode, 0)
        self.assertIn("missing or unsupported npm dist.integrity", self._out(res_weak).lower())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertNotIn("npm ", self.commands_log())

        # 3) Untrusted HTTPS tarball URL (which mock curl CAN serve with matching integrity) -> refused ONLY by URL pin
        evil_url = f"https://registry.npmjs.org/@evil/sync-server/-/sync-server-{NIGHTLY_NEW}.tgz"
        self._configure_registry(
            version_overrides={
                NIGHTLY_NEW: self._make_version_entry(NIGHTLY_NEW, tarball_url=evil_url)
            }
        )
        self._clear_logs()
        res_url = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_url.returncode, 0)
        self.assertIn("refusing untrusted npm tarball url", self._out(res_url).lower())
        self.assertNotIn(evil_url, self._curl_urls())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertNotIn("npm ", self.commands_log())

        # 4) Metadata version mismatch -> refused with specific error
        self._configure_registry(
            version_overrides={
                NIGHTLY_NEW: self._make_version_entry(NIGHTLY_NEW, reported_version=NIGHTLY_OLDER)
            }
        )
        self._clear_logs()
        res_mis = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_mis.returncode, 0)
        self.assertIn("does not match requested target", self._out(res_mis).lower())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertNotIn("npm ", self.commands_log())

        # 5) Missing nightly dist-tag, malformed JSON, oversized (>64 KiB) dist-tags, or HTTP error -> refused fail-closed
        self._configure_registry(nightly_ver=None)
        self._clear_logs()
        res_missing_tag = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_missing_tag.returncode, 0)
        self.assertIn("--max-filesize 65536", self.commands_log())
        self.assertIn("missing 'nightly' dist-tag", self._out(res_missing_tag).lower())
        self.assertIn("failed to parse npm dist-tags", self.install_log().lower())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertNotIn("npm ", self.commands_log())

        self._configure_registry(dist_tags_raw="{not-valid-json")
        self._clear_logs()
        res_bad_json = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_bad_json.returncode, 0)
        self.assertIn("failed to parse npm dist-tags", self.install_log().lower())
        self.assertIn("invalid npm dist-tags json", self._out(res_bad_json).lower())
        self.assertNotIn("apt-get", self.commands_log())

        self._configure_registry(dist_tags_raw='{"nightly":"' + ("x" * 70000) + '"}')
        self._clear_logs()
        res_oversize = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_oversize.returncode, 0)
        self.assertIn("failed to fetch npm dist-tags", self._out(res_oversize).lower())
        self.assertNotIn("apt-get", self.commands_log())

        self._configure_registry(fail_dist_tags=True)
        self._clear_logs()
        res_fail_tags = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_fail_tags.returncode, 0)
        self.assertIn("failed to fetch npm dist-tags", self._out(res_fail_tags).lower())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertNotIn("npm ", self.commands_log())
        self.assertNotIn(f"/{STABLE_VER}", "\n".join(self._curl_urls()))

    def test_nightly_metadata_pointing_at_other_versions_tarball_refused_early(self):
        stable_entry = self._make_version_entry(STABLE_VER)
        forged = json.loads(json.dumps(stable_entry))
        forged["version"] = NIGHTLY_NEW  # dist.tarball/integrity/shasum still name sync-server-26.12.0.tgz
        self._configure_registry(version_overrides={NIGHTLY_NEW: forged, STABLE_VER: stable_entry})
        self._clear_logs()
        res = self.run_install(AF_PASS="AuditPass!1", AF_UPDATE_CHANNEL="nightly", AF_VERSION_SCHEME="semver")
        self.assertNotEqual(res.returncode, 0, "cross-version tarball accepted:\n" + self._out(res)[-1500:])
        self.assertIn("refusing untrusted npm tarball url", self._out(res).lower())
        self.assertNotIn(stable_entry["dist"]["tarball"], self._curl_urls())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertNotIn("npm ", self.commands_log())

    def test_nightly_corrupt_tarball_and_shasum_mismatch_refused(self):
        # 1) Corrupt tarball bytes (SHA-512 mismatch against dist.integrity) -> refused before npm
        self._configure_registry(
            version_overrides={
                NIGHTLY_NEW: self._make_version_entry(
                    NIGHTLY_NEW, tarball_bytes=b"corrupted-nightly-tarball-payload"
                )
            }
        )
        self._clear_logs()
        res_corrupt = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_corrupt.returncode, 0)
        self.assertIn("sha-512 integrity mismatch", self._out(res_corrupt).lower())
        self.assertNotIn("npm ", self.commands_log())
        self.assertFalse((self.app_dir / ".af-version").exists())

        # 2) Valid SHA-512 dist.integrity, mismatched dist.shasum -> refused before npm
        self._configure_registry(
            version_overrides={
                NIGHTLY_NEW: self._make_version_entry(NIGHTLY_NEW, shasum="0" * 40)
            }
        )
        self._clear_logs()
        res_shasum = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_shasum.returncode, 0)
        self.assertIn("sha-1 dist.shasum mismatch", self._out(res_shasum).lower())
        self.assertNotIn("npm ", self.commands_log())
        self.assertFalse((self.app_dir / ".af-version").exists())

        # 3) HTML error page served instead of tarball -> refused by HTML guard
        self._configure_registry(
            version_overrides={
                NIGHTLY_NEW: self._make_version_entry(
                    NIGHTLY_NEW, tarball_bytes=b"<!doctype html><html><body>502</body></html>"
                )
            }
        )
        self._clear_logs()
        res_html = self.run_install(AF_PASS="NightlyPass!1", AF_UPDATE_CHANNEL="nightly")
        self.assertNotEqual(res_html.returncode, 0)
        self.assertIn("is an html page, not a tarball", self._out(res_html).lower())
        self.assertNotIn("npm ", self.commands_log())

    def test_stable_latest_prerelease_shasum_and_absent_shasum(self):
        # Stable refuses a prerelease returned by /latest (exercises per-channel metadata regex)
        self._configure_registry(latest_ver=NIGHTLY_NEW, nightly_ver=NIGHTLY_NEW)
        self._clear_logs()
        res_pre = self.run_install(AF_PASS="AuditPass!1")
        self.assertNotEqual(res_pre.returncode, 0)
        self.assertIn("invalid npm version resolved for channel 'stable'", self._out(res_pre).lower())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertNotIn("npm ", self.commands_log())

        # Stable refuses a dist.shasum mismatch
        self._configure_registry(
            version_overrides={STABLE_VER: self._make_version_entry(STABLE_VER, shasum="0" * 40)}
        )
        self._clear_logs()
        res_bad_sha = self.run_install(AF_PASS="AuditPass!1")
        self.assertNotEqual(res_bad_sha.returncode, 0)
        self.assertIn("sha-1 dist.shasum mismatch", self._out(res_bad_sha).lower())
        self.assertNotIn("npm ", self.commands_log())

        # Stable still installs when dist.shasum is absent
        self._configure_registry(
            version_overrides={STABLE_VER: self._make_version_entry(STABLE_VER, shasum=None)}
        )
        res_no_sha = self.run_install(AF_PASS="AuditPass!1")
        self.assertEqual(res_no_sha.returncode, 0, self._out(res_no_sha)[-1500:])
        self.assertEqual(self._receipt(), STABLE_VER)

    def test_semver_ordering_promotion_and_no_silent_downgrade(self):
        # 1) Install Stable 26.12.0
        res_s1 = self.run_install(AF_PASS="OrderPass!1", AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res_s1.returncode, 0, res_s1.stdout + res_s1.stderr + self.install_log())
        self.assertEqual(self._receipt(), STABLE_VER)

        # 2) Move Stable 26.12.0 -> Nightly 27.1.0-nightly.20261220 (newer under SemVer)
        res_n1 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_OLDER,
        )
        self.assertEqual(res_n1.returncode, 0, res_n1.stdout + res_n1.stderr + self.install_log())
        self.assertEqual(self._receipt(), NIGHTLY_OLDER)

        # 3) Advance Nightly 27.1.0-nightly.20261220 -> Nightly 27.1.0-nightly.20261221
        res_n2 = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_n2.returncode, 0, res_n2.stdout + res_n2.stderr + self.install_log())
        self.assertEqual(self._receipt(), NIGHTLY_NEW)

        # 4) Nightly -> older Nightly (27.1.0-nightly.20261221 -> 27.1.0-nightly.20261220) refused BEFORE apt-get
        self._clear_logs()
        res_ndown = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_TARGET_VERSION=NIGHTLY_OLDER,
        )
        self.assertNotEqual(res_ndown.returncode, 0)
        self.assertIn("downgrade", (res_ndown.stdout + res_ndown.stderr + self.install_log()).lower())
        self.assertEqual(self.commands_log(), "")
        self.assertEqual(self._receipt(), NIGHTLY_NEW)

        # 5) Nightly 27.1.0-nightly.20261221 -> older Stable 26.12.0 refused (without AF_CHANNEL_SWITCH=1)
        #    Test BOTH via /latest and via AF_TARGET_VERSION, with AF_VERSION_SCHEME unset!
        self._clear_logs()
        res_sdown_target = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_TARGET_VERSION=STABLE_VER,
        )
        self.assertNotEqual(res_sdown_target.returncode, 0)
        self.assertIn("downgrade", self._out(res_sdown_target).lower())
        self.assertEqual(self.commands_log(), "")
        self.assertEqual(self._receipt(), NIGHTLY_NEW)

        self._clear_logs()
        res_sdown_latest = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
        )
        self.assertNotEqual(res_sdown_latest.returncode, 0)
        self.assertIn("downgrade", self._out(res_sdown_latest).lower())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertEqual(self._receipt(), NIGHTLY_NEW)

        # 6) Nightly 27.1.0-nightly.20261221 -> newer Stable 27.1.0 ALLOWED even with AF_VERSION_SCHEME unset
        #    and AF_CHANNEL_SWITCH=0 (SemVer prerelease precedence: X.Y.Z-nightly.N < X.Y.Z).
        self._configure_registry(latest_ver=STABLE_PROMOTED, nightly_ver=NIGHTLY_NEW)
        res_promote = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="0",
        )
        self.assertEqual(res_promote.returncode, 0, self._out(res_promote))
        self.assertEqual(self._receipt(), STABLE_PROMOTED)

        # 7) Stable 27.1.0 -> Nightly 27.1.0-nightly.20261221 (same base, prerelease < final!) REFUSED
        #    as a silent downgrade when AF_CHANNEL_SWITCH=0 (even with AF_VERSION_SCHEME unset!).
        self._clear_logs()
        res_pre_down = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="0",
            AF_TARGET_VERSION=NIGHTLY_NEW,
        )
        self.assertNotEqual(res_pre_down.returncode, 0)
        self.assertIn("downgrade", self._out(res_pre_down).lower())
        self.assertEqual(self.commands_log(), "")
        self.assertEqual(self._receipt(), STABLE_PROMOTED)

        # 8) AF_CHANNEL_SWITCH=1 on update MUST still refuse a SemVer downgrade (27.1.0 -> 27.1.0-nightly.N)
        self._clear_logs()
        res_switch_down = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=NIGHTLY_NEW,
        )
        self.assertNotEqual(res_switch_down.returncode, 0)
        self.assertIn("downgrade", self._out(res_switch_down).lower())
        self.assertEqual(self.commands_log(), "")
        self.assertEqual(self._receipt(), STABLE_PROMOTED)

    def test_nightly_dist_tag_below_installed_refused_without_switch_before_apt(self):
        """Release-day overlap via dist-tag path (no AF_TARGET_VERSION, AF_CHANNEL_SWITCH=0):
        post-metadata SemVer check must refuse BEFORE apt-get."""
        self._configure_registry(latest_ver=STABLE_PROMOTED, nightly_ver=NIGHTLY_NEW)
        res_s = self.run_install(AF_PASS="AuditPass!1", AF_UPDATE_CHANNEL="stable")
        self.assertEqual(res_s.returncode, 0, self._out(res_s))
        self._clear_logs()
        res = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="0",
            AF_VERSION_SCHEME="semver",
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("downgrade", self._out(res).lower())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertEqual(self._receipt(), STABLE_PROMOTED)

    def test_channel_switch_update_nightly_to_newer_stable_allowed(self):
        """Case 1a: update-check-gated Nightly -> strictly newer Stable with AF_CHANNEL_SWITCH=1 succeeds."""
        res_n = self.run_install(
            AF_PASS="SwitchPass!1",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_n.returncode, 0, self._out(res_n))
        self.assertEqual(self._receipt(), NIGHTLY_NEW)

        self._configure_registry(latest_ver=STABLE_PROMOTED, nightly_ver=NIGHTLY_NEW)
        res_promote = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=STABLE_PROMOTED,
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_promote.returncode, 0, self._out(res_promote))
        self.assertEqual(self._receipt(), STABLE_PROMOTED)

    def test_catalog_withdrawal_reinstall_moves_nightly_to_older_stable(self):
        """Case 1b: catalog-withdrawal Reinstall (action=reinstall, stable, AF_CHANNEL_SWITCH=1,
        no target, AF_VERSION_SCHEME unset) moves Nightly back to Stable even when Stable is older."""
        res_n = self.run_install(
            AF_PASS="WithdrawPass!1",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_n.returncode, 0, self._out(res_n))
        self.assertEqual(self._receipt(), NIGHTLY_NEW)

        res_reinstall = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
        )
        self.assertEqual(res_reinstall.returncode, 0, self._out(res_reinstall))
        self.assertEqual(self._receipt(), STABLE_VER)

    def _assert_refused_before_fetch_or_staging(self, res, opt_before, lock_mtime):
        """Case 2 refusal must precede the packument/tarball/Node.js fetches and any staging."""
        self.assertIn("refusing channel-switch downgrade", self._out(res).lower())
        urls = self._curl_urls()
        self.assertNotIn(PACKUMENT_URL, urls, urls)
        self.assertFalse([u for u in urls if u.endswith(".tgz")], urls)
        self.assertFalse([u for u in urls if "nodejs.org" in u], urls)
        self.assertEqual(sorted(p.name for p in (self.root / "opt").iterdir()), opt_before)
        lock = self.root / "install/.actualbudget.lock"
        if lock_mtime is not None:
            self.assertEqual(lock.stat().st_mtime_ns, lock_mtime)
        self.assertEqual(sorted(p.name for p in (self.root / "var/tmp/scratch").iterdir()), [])

    def _opt_and_lock_state(self):
        lock = self.root / "install/.actualbudget.lock"
        return (
            sorted(p.name for p in (self.root / "opt").iterdir()),
            lock.stat().st_mtime_ns if lock.exists() else None,
        )

    def test_channel_switch_install_without_target_refuses_downgrades_before_apt(self):
        """Case 2: API install-on-installed with AF_CHANNEL_SWITCH=1 and no target must refuse
        downgrades before any host change (both Nightly->older Stable and release-day Stable->Nightly)."""
        # 2a) Nightly 27.1.0-nightly.20261221 -> older Stable 26.12.0
        res_n = self.run_install(
            AF_PASS="AuditPass!1",
            AF_UPDATE_CHANNEL="nightly",
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_n.returncode, 0, self._out(res_n))
        self.assertEqual(self._receipt(), NIGHTLY_NEW)

        opt_before, lock_mtime = self._opt_and_lock_state()
        self._clear_logs()
        res_n2s = self.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
        )
        self.assertNotEqual(res_n2s.returncode, 0, "silent downgrade accepted:\n" + self._out(res_n2s)[-2000:])
        self.assertIn("downgrade", self._out(res_n2s).lower())
        cmds_n2s = self.commands_log()
        for forbidden in ("apt-get", "useradd", "npm ", "systemctl stop", "systemctl start", "systemctl restart", "systemctl enable", "systemctl daemon-reload"):
            self.assertNotIn(forbidden, cmds_n2s)
        self.assertEqual(self._receipt(), NIGHTLY_NEW)
        self._assert_refused_before_fetch_or_staging(res_n2s, opt_before, lock_mtime)

        # Promote to Stable 27.1.0, then test 2b) release-day overlap: Stable 27.1.0 -> 27.1.0-nightly.20261221
        self._configure_registry(latest_ver=STABLE_PROMOTED, nightly_ver=NIGHTLY_NEW)
        res_up = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_UPDATE_CHANNEL="stable",
            AF_CHANNEL_SWITCH="1",
            AF_TARGET_VERSION=STABLE_PROMOTED,
            AF_VERSION_SCHEME="semver",
        )
        self.assertEqual(res_up.returncode, 0, self._out(res_up))
        self.assertEqual(self._receipt(), STABLE_PROMOTED)

        opt_before, lock_mtime = self._opt_and_lock_state()
        self._clear_logs()
        res_s2n = self.run_install(
            AF_PACKAGE_ACTION="install",
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
        )
        self.assertNotEqual(res_s2n.returncode, 0, "silent release-day downgrade accepted:\n" + self._out(res_s2n)[-2000:])
        self.assertIn("downgrade", self._out(res_s2n).lower())
        cmds_s2n = self.commands_log()
        for forbidden in ("apt-get", "useradd", "npm ", "systemctl stop", "systemctl start", "systemctl restart", "systemctl enable", "systemctl daemon-reload"):
            self.assertNotIn(forbidden, cmds_s2n)
        self.assertEqual(self._receipt(), STABLE_PROMOTED)
        self._assert_refused_before_fetch_or_staging(res_s2n, opt_before, lock_mtime)

        # Reinstall + nightly + AF_CHANNEL_SWITCH=1 is NOT a catalog-withdrawal exception -> also refused
        self._clear_logs()
        res_reinst_n = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_UPDATE_CHANNEL="nightly",
            AF_CHANNEL_SWITCH="1",
            AF_VERSION_SCHEME="semver",
        )
        self.assertNotEqual(res_reinst_n.returncode, 0)
        self.assertIn("downgrade", self._out(res_reinst_n).lower())
        self.assertNotIn("apt-get", self.commands_log())
        self.assertEqual(self._receipt(), STABLE_PROMOTED)

    def test_unsupported_version_scheme_refused_before_host_changes(self):
        for bad_scheme in ("debian", "date", "pep440", "commit"):
            with self.subTest(bad_scheme=bad_scheme):
                self._clear_logs()
                res = self.run_install(
                    AF_PASS="SchemePass!1",
                    AF_UPDATE_CHANNEL="stable",
                    AF_VERSION_SCHEME=bad_scheme,
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("unsupported af_version_scheme", self._out(res).lower())
                self.assertEqual(self.commands_log(), "")
                self.assertFalse(self.app_dir.exists())

    def test_early_channel_guard_matches_af_update_channel_accepted_set(self):
        versions_apt = ROOT / "packages/lib/versions_apt.sh"
        cases = ("", "stable", "nightly", "edge", "beta", "STABLE", "nightly ")
        for raw_val in cases:
            with self.subTest(raw_val=raw_val):
                lib_res = subprocess.run(
                    ["bash", "-c", f'source "{versions_apt}" && af_update_channel'],
                    env={"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "AF_UPDATE_CHANNEL": raw_val},
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
                # Run installer without AF_PASS: accepted channels pass the early guard and fail on missing
                # password; rejected channels fail immediately at the early guard with Invalid AF_UPDATE_CHANNEL.
                inst_res = self.run_install(AF_UPDATE_CHANNEL=raw_val)
                if raw_val in ("", "stable", "nightly"):
                    self.assertEqual(lib_res.returncode, 0, lib_res.stderr)
                    self.assertNotIn("Invalid AF_UPDATE_CHANNEL", inst_res.stderr)
                    self.assertIn("AF_ACTUALBUDGET_ALLOW_OPEN_SETUP=1", inst_res.stderr)
                else:
                    self.assertNotEqual(lib_res.returncode, 0)
                    self.assertNotEqual(inst_res.returncode, 0)
                    self.assertIn("Invalid AF_UPDATE_CHANNEL value:", lib_res.stderr)
                    self.assertIn("Invalid AF_UPDATE_CHANNEL value:", inst_res.stderr)

    def test_invalid_update_channel_refused_before_any_change(self):
        creds_file = self.root / "var/lib/aetherflow/.master.creds"
        for bad_ch in ("edge", "beta", "next", "nightly;id"):
            for env_extra in (
                {"AF_UPDATE_CHANNEL": bad_ch, "AF_PASS": "SomePass!1"},
                {"AF_UPDATE_CHANNEL": bad_ch},
            ):
                with self.subTest(bad_ch=bad_ch, has_pass="AF_PASS" in env_extra):
                    self._clear_logs()
                    res = self.run_install(**env_extra)
                    self.assertNotEqual(res.returncode, 0)
                    self.assertIn("Invalid AF_UPDATE_CHANNEL", res.stderr)
                    self.assertEqual(self.commands_log(), "")
                    self.assertFalse(self.app_dir.exists())
                    self.assertFalse(self.data_dir.exists())
                    self.assertFalse(self.config_dir.exists())
                    self.assertFalse(creds_file.exists())


if __name__ == "__main__":
    unittest.main()
