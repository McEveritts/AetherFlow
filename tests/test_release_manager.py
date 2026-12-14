#!/usr/bin/env python3
import contextlib
import hashlib
import io
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import tarfile
import time
import tempfile
import textwrap
import unittest


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "deploy" / "release-manager.sh"
PEER_MANAGED_RS = ROOT / "backend-rs" / "crates" / "af-models" / "src" / "peer_managed.rs"


def _parse_rust_peer_managed_headers() -> tuple[str, str]:
    text = PEER_MANAGED_RS.read_text(encoding="utf-8")
    canonical = re.search(
        r'pub\s+const\s+PEER_MANAGED_HEADER\s*:\s*&str\s*=\s*"([^"]+)";',
        text,
    )
    legacy = re.search(
        r'pub\s+const\s+LEGACY_PEER_TRANSCODE_MANAGED_HEADER\s*:\s*&str\s*=\s*"([^"]+)";',
        text,
    )
    if not canonical or not legacy:
        raise AssertionError(
            f"Failed to parse peer managed header constants from {PEER_MANAGED_RS}"
        )
    return canonical.group(1), legacy.group(1)


def _parse_shell_peer_managed_headers() -> tuple[str, str]:
    text = SCRIPT.read_text(encoding="utf-8")
    canonical = re.search(
        r'^AF_PEER_MANAGED_HEADER="([^"]+)"$',
        text,
        flags=re.MULTILINE,
    )
    legacy = re.search(
        r'^AF_LEGACY_PEER_TRANSCODE_MANAGED_HEADER="([^"]+)"$',
        text,
        flags=re.MULTILINE,
    )
    if not canonical or not legacy:
        raise AssertionError(
            f"Failed to parse AF_*_HEADER assignments from {SCRIPT}"
        )
    return canonical.group(1), legacy.group(1)


def _resolve_openable_tmp_root() -> str:
    cand = Path(tempfile.gettempdir()).resolve()
    if all(os.access(p, os.R_OK | os.X_OK) for p in (cand, *cand.parents)):
        return str(cand)
    if Path("/tmp").is_dir() and os.access("/tmp", os.R_OK | os.W_OK | os.X_OK):
        return str(Path("/tmp").resolve())
    return str(cand)


RESOLVED_TMP_ROOT = _resolve_openable_tmp_root()
REAL_TOOLS = (
    "sqlite3", "flock", "mkdir", "date", "cp", "mv", "ln", "rm", "cat", "tee",
    "find", "awk", "grep", "sed", "mktemp", "readlink", "chmod", "chown", "id",
    "head", "cut", "tr", "sha256sum", "tar", "gzip", "python3", "touch", "sleep",
    "basename", "dirname", "sort", "tail", "runuser", "sh", "stat", "openssl",
    "install", "cmp",
)

CURL_MOCK = r'''#!/usr/bin/python3
import hashlib
import os
from pathlib import Path
import shutil
import sys

root = Path(os.environ["TEST_ROOT"])
arguments = sys.argv[1:]
with (root / "commands").open("a") as output:
    output.write("curl " + " ".join(arguments) + "\n")
if os.environ.get("TEST_FORBID_CURL") == "1":
    sys.stderr.write("curl forbidden\n")
    sys.exit(1)

def url_of(args):
    for arg in reversed(args):
        if arg.startswith("http://") or arg.startswith("https://"):
            return arg
    return ""

url = url_of(arguments)
if "api.github.com" in url:
    if os.environ.get("TEST_API_RATE_LIMITED") == "1":
        sys.exit(22)
    print(os.environ.get("TEST_RELEASES_JSON", '[{"tag_name":"v4.0.0","draft":false,"prerelease":false,"target_commitish":"master"}]'))
    sys.exit(0)
if url.endswith("/releases/latest"):
    print(os.environ.get("TEST_LATEST_URL", "https://github.com/McEveritts/AetherFlow/releases/tag/v4.0.0"), end="")
    sys.exit(0)
if url.endswith("/aetherflow-linux-amd64.tar.gz"):
    target = Path(arguments[arguments.index("-o") + 1])
    shutil.copyfile(root / "artifact.tar.gz", target)
    sys.exit(0)
if url.endswith("/SHA256SUMS"):
    target = Path(arguments[arguments.index("-o") + 1])
    shutil.copyfile(root / "SHA256SUMS", target)
    sys.exit(0)
custom_health_url = os.environ.get("TEST_ALLOW_HEALTH_URL", "")
if url.endswith("/health/ready") or (custom_health_url and url == custom_health_url):
    is_rollback = (root / "current").exists() and (root / "current").resolve().name == "100"
    if is_rollback and "TEST_ROLLBACK_HEALTH_CODE" in os.environ:
        body = os.environ.get("TEST_ROLLBACK_HEALTH_BODY", '{"database":"ok","redis":"disabled","status":"ready","uptime":"0.0s"}')
        code = os.environ["TEST_ROLLBACK_HEALTH_CODE"]
    else:
        corrupt = os.environ.get("TEST_CORRUPT_DB", "")
        if corrupt:
            target = Path(corrupt)
            target.write_bytes(b"not a database")
            Path(corrupt + "-wal").write_text("wal")
            Path(corrupt + "-shm").write_text("shm")
        body = os.environ.get("TEST_HEALTH_BODY", '{"database":"ok","redis":"disabled","status":"ready","uptime":"0.0s"}')
        code = os.environ.get("TEST_HEALTH_CODE", "200")
    sys.stdout.write(body)
    if not body.endswith("\n"):
        sys.stdout.write("\n")
    sys.stdout.write(code)
    sys.exit(0)
sys.stderr.write("unexpected curl " + url + "\n")
sys.exit(1)
'''

SYSTEMCTL_MOCK = r'''#!/usr/bin/python3
import os
import sys

root_commands = os.environ["TEST_ROOT"] + "/commands"
arguments = sys.argv[1:]
with open(root_commands, "a") as output:
    output.write("systemctl " + " ".join(arguments) + "\n")
if arguments and arguments[0] == "show":
    if "User" in arguments:
        import pwd
        print(os.environ.get("TEST_SERVICE_USER", pwd.getpwuid(os.getuid()).pw_name))
    else:
        print(os.environ.get("TEST_UNIT_ENV", "Environment="))
if arguments == ["stop", "aetherflow-api.service", "aetherflow-runner.service"] and os.environ.get("TEST_FAIL_DATABASE_STOP") == "1":
    sys.exit(1)
if arguments == ["is-active", "--quiet", "af-transcode-worker.service"]:
    sys.exit(0 if os.environ.get("TEST_TRANSCODE_WORKER_ACTIVE") == "1" else 3)
if arguments == ["is-enabled", "af-transcode-worker.service"]:
    state = os.environ.get("TEST_TRANSCODE_WORKER_ENABLED_STATE") or (
        "enabled" if os.environ.get("TEST_TRANSCODE_WORKER_ENABLED") == "1" else "disabled"
    )
    print(state)
    # Like systemd: exit 0 for enabled, enabled-runtime, static, alias, indirect, generated, transient.
    sys.exit(1 if state in ("disabled", "masked", "linked", "linked-runtime") else 0)
if arguments == ["restart", "af-transcode-worker.service"] and os.environ.get("TEST_FAIL_WORKER_RESTART") == "1":
    sys.exit(1)
sys.exit(0)
'''

SQLITE_WRAPPER = r'''#!/usr/bin/python3
import os
from pathlib import Path
import re
import sys

arguments = sys.argv[1:]
backup_arg = next((arg for arg in arguments if arg.startswith(".backup")), "")
if backup_arg and ".bak" in backup_arg:
    match = re.search(r"'([^']+)'", backup_arg)
    if not match:
        sys.exit(1)
    dest = Path(match.group(1))
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes(b"this is not a sqlite database")
    sys.exit(0)
real = os.environ["TEST_REAL_SQLITE"]
os.execv(real, [real, *arguments])
'''


class ReleaseManagerTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(dir=RESOLVED_TMP_ROOT)
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.data = self.root / "var" / "lib" / "aetherflow"
        self.env_dir = self.root / "etc" / "aetherflow"
        self.legacy_root = self.root / "opt" / "AetherFlow"
        self.dry = self.root / "dryrun"
        self.releases = self.root / "releases"
        self.current = self.root / "current"
        self.units = self.root / "etc" / "systemd" / "system"
        self.mock = self.root / "mock-bin"
        self.tools = self.root / "tool-bin"
        for directory in (self.data, self.env_dir, self.legacy_root, self.dry, self.releases, self.units, self.mock, self.tools):
            directory.mkdir(parents=True)
        self.env_file = self.env_dir / "aetherflow.env"
        self.commands = self.root / "commands"
        self.commands.write_text("")
        self.real_sqlite = shutil.which("sqlite3")
        self.bash = shutil.which("bash")
        if not self.real_sqlite or not self.bash:
            self.skipTest("sqlite3 and bash are required")
        search_path = os.environ.get("PATH", "") + ":/usr/sbin:/sbin"
        for name in REAL_TOOLS:
            source = shutil.which(name, path=search_path)
            if source:
                os.symlink(source, self.tools / name)
        self.write_executable(self.mock / "curl", CURL_MOCK)
        self.write_executable(self.mock / "systemctl", SYSTEMCTL_MOCK)
        self.write_executable(self.mock / "chown", "#!/bin/sh\nexit 0\n")
        if os.geteuid() != 0:
            self.write_executable(self.mock / "runuser", r'''#!/usr/bin/python3
import os
from pathlib import Path
import sys
arguments = sys.argv[1:]
user = arguments[arguments.index('-u') + 1]
release = Path(arguments[-1])
if user == 'nobody':
    if os.environ.get('TEST_INACCESSIBLE_RELEASE') == '1':
        sys.exit(1)
    if any(path.stat().st_mode & 0o005 != 0o005 for path in (release, release.parent)):
        sys.exit(1)
inner = arguments[arguments.index('--') + 1:]
os.execvp(inner[0], inner)
''')
        self.write_artifact()

    def write_executable(self, path, source):
        path.write_text(textwrap.dedent(source).lstrip("\n") if source.startswith("\n") else source)
        path.chmod(0o755)

    def write_db(self, path, marker):
        path.parent.mkdir(parents=True, exist_ok=True)
        if path.exists():
            path.unlink()
        subprocess.run(
            [self.real_sqlite, str(path),
             "CREATE TABLE marker(kind TEXT); INSERT INTO marker VALUES ('" + marker + "');"],
            check=True, capture_output=True, text=True,
        )

    def marker(self, path):
        result = subprocess.run(
            [self.real_sqlite, str(path), "SELECT kind FROM marker;"],
            check=True, capture_output=True, text=True,
        )
        return result.stdout.strip()

    def write_artifact(
        self,
        version=b"v4.0.0\n",
        index=b"<html>app</html>",
        wasm=b"wasm",
        include_transcode=True,
        packages_tag=b"v1",
        af_binary=b"cli-fixture",
    ):
        binary = b"#!/bin/bash\necho aetherflow-api\n"
        unit = b"[Service]\nExecStart=/opt/AetherFlow/current/aetherflow-api\nFrom=artifact\n"
        runner = b"[Service]\nExecStart=/opt/AetherFlow/current/aetherflow-api runner\nFrom=artifact\n"
        entries = [
            ("aetherflow-api", binary, 0o755),
            (".version", version, 0o644),
            ("web/dist/index.html", index, 0o600),
            ("bin/af", af_binary, 0o755 if af_binary.startswith(b"#!") else 0o600),
            ("bin/speedtest-backend", b"speedtest-fixture", 0o600),
            ("plugins/telemetry-inspector/plugin.manifest.json", b'{"id":"telemetry-inspector"}\n', 0o600),
            ("plugins/telemetry-inspector/backend/hooks/start.sh", b"#!/usr/bin/env bash\nexit 0\n", 0o600),
            ("plugins/telemetry-inspector/backend/runtime.py", b"print('ok')\n", 0o600),
            ("plugins/telemetry-inspector/frontend/dist/index.html", b"<!doctype html>\n", 0o600),
            ("web/dist/app.wasm", wasm, 0o644),
            ("deploy/systemd/aetherflow-api.service", unit, 0o644),
            ("deploy/systemd/aetherflow-runner.service", runner, 0o644),
        ]
        if include_transcode:
            entries.insert(5, ("bin/af-transcode", b"transcode-fixture", 0o600))
        if packages_tag is not None:
            entries.extend([
                ("packages/common.sh", b"#!/bin/bash\n# common " + packages_tag + b"\n", 0o644),
                ("packages/lib/cli_shim.sh", b"#!/bin/bash\n# cli_shim " + packages_tag + b"\n", 0o644),
                ("packages/package/install/installpackage-Nginx", b"#!/bin/bash\n# nginx " + packages_tag + b"\n", 0o755),
                ("packages/system/af", b"#!/bin/bash\n# legacy-af " + packages_tag + b"\n", 0o755),
                ("packages/system/af-certbot-sync", b"#!/bin/bash\n# certbot-sync " + packages_tag + b"\n", 0o600),
                ("packages/system/af-systemd-sandbox", b"#!/bin/bash\n# systemd-sandbox " + packages_tag + b"\n", 0o600),
            ])
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
            directory = tarfile.TarInfo(".")
            directory.type = tarfile.DIRTYPE
            directory.mode = 0o700
            directory.uid = directory.gid = 1001
            archive.addfile(directory)
            for name, payload, mode in entries:
                info = tarfile.TarInfo(name)
                info.size = len(payload)
                info.mode = mode
                info.uid = info.gid = 1001
                archive.addfile(info, io.BytesIO(payload))
        data = buffer.getvalue()
        (self.root / "artifact.tar.gz").write_bytes(data)
        digest = hashlib.sha256(data).hexdigest()
        (self.root / "SHA256SUMS").write_text(digest + "  aetherflow-linux-amd64.tar.gz\n")

    def base_env(self, **extra):
        env = os.environ.copy()
        for key in ("AF_DB_PATH", "AF_OFFLINE", "DB_PATH", "AETHERFLOW_DB_PATH"):
            env.pop(key, None)
        env.update({
            "PATH": f"{self.mock}:{self.tools}",
            "TEST_ROOT": str(self.root),
            "TEST_REAL_SQLITE": self.real_sqlite,
            "DATA_DIR": str(self.data),
            "ENV_DIR": str(self.env_dir),
            "ENV_FILE": str(self.env_file),
            "LOG_FILE": str(self.root / "deploy.log"),
            "RELEASES_DIR": str(self.releases),
            "CURRENT_LINK": str(self.current),
            "REPO_DIR": str(self.root / "repo"),
            "SYSTEMD_UNITS_DST": str(self.units),
            "CLI_BIN_DIR": str(self.root / "usr" / "local" / "bin"),
            "LEGACY_BIN_ROOT": str(self.root / "usr" / "local" / "bin" / "AetherFlow"),
            "SYS_BIN_DIR": str(self.root / "usr" / "bin"),
            "TRANSCODE_SHIM_PATH": str(self.root / "usr" / "lib" / "aetherflow" / "transcode" / "ffmpeg"),
            "DRY_RUN_ROOT": str(self.dry),
            "LEGACY_OPT_ROOT": str(self.legacy_root),
            "HEALTH_ENDPOINT": "http://127.0.0.1:9/health/ready",
            "HEALTH_RETRIES": "2",
            "HEALTH_INTERVAL": "0",
            "SNAPSHOT_TIMEOUT": "5",
            "MAX_RELEASES": "3",
            "AETHERFLOW_SKIP_PROVENANCE_VERIFY": "1",
        })
        for key, value in extra.items():
            if value is None:
                env.pop(key, None)
            else:
                env[key] = value
        return env

    def run_manager(self, *args, **extra):
        # Model the runner scheduler: a worker must receive an existing admitted
        # receipt plus the directory identity captured before worker dispatch.
        if "--job-status-file" in args:
            import json
            status_file = Path(args[args.index("--job-status-file") + 1])
            unit = args[args.index("--job-unit") + 1]
            status_file.parent.mkdir(parents=True, exist_ok=True)
            metadata = status_file.parent.stat()
            extra.setdefault("AETHERFLOW_SELF_UPDATE_DIRECTORY_DEV", str(metadata.st_dev))
            extra.setdefault("AETHERFLOW_SELF_UPDATE_DIRECTORY_INO", str(metadata.st_ino))
            if not status_file.exists():
                status_file.write_text(json.dumps({"status": "launching", "completed": False,
                    "success": False, "job_unit": unit, "error": "", "exit_code": None}))
        if args and args[0] == "deploy":
            self.wait_for_free_release_epoch()
        return subprocess.run(
            [self.bash, str(SCRIPT), *args],
            env=self.base_env(**extra),
            text=True, capture_output=True, timeout=30,
        )

    def wait_for_free_release_epoch(self):
        # release-manager.sh names each release directory after `date +%s`, so a second deploy
        # in the same wall-clock second fails Stage 1 with "Release target already exists".
        if not self.releases.is_dir():
            return
        taken = {int(path.name) for path in self.releases.iterdir() if path.name.isdigit()}
        while int(time.time()) in taken:
            time.sleep(0.05)

    def snapshot(self):
        found = list((self.dry / "releases").glob("*/data-snapshot/aetherflow.sqlite.bak"))
        if not found:
            found = list(self.releases.glob("*/data-snapshot/aetherflow.sqlite.bak"))
        self.assertEqual(len(found), 1, f"expected one snapshot, found {found}")
        return found[0]

    def test_late_worker_cannot_reopen_a_terminal_receipt(self):
        import json

        status_file = self.root / "closed-job.json"
        terminal = {"status": "failed", "completed": True, "success": False,
                    "job_unit": "aetherflow-self-update-deploy-nightly-aabbccdd.service",
                    "error": "launch interrupted", "exit_code": 1}
        status_file.write_text(json.dumps(terminal))
        original = status_file.read_bytes()
        result = self.run_manager("cleanup", "--job-status-file", str(status_file),
                                  "--job-unit", terminal["job_unit"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("admission was closed", result.stdout + result.stderr)
        self.assertEqual(status_file.read_bytes(), original)
        self.assertFalse((self.releases / ".release.lock").exists())

    def test_live_owner_blocks_standalone_release_and_dead_owner_is_interrupted(self):
        import fcntl
        import sqlite3
        import uuid

        database = self.data / "aetherflow.sqlite"
        owner = str(uuid.uuid4())
        owners = database.with_suffix(".lifecycle-owners")
        owners.mkdir()
        with contextlib.closing(sqlite3.connect(database)) as connection, connection:
            connection.execute("PRAGMA journal_mode=WAL")
            connection.execute("CREATE TABLE package_lifecycle_jobs(package_id TEXT,job_id TEXT,action TEXT,status TEXT,started_at TEXT,finished_at TEXT,owner_id TEXT)")
            connection.execute("INSERT INTO package_lifecycle_jobs VALUES ('fixture','job','update','updating','now','',?)", (owner,))
        with (owners / owner).open("a+b") as lease:
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
            blocked = self.run_manager("cleanup")
        self.assertNotEqual(blocked.returncode, 0, blocked.stdout + blocked.stderr)
        self.assertIn("lifecycle orchestration is active", blocked.stdout + blocked.stderr)
        self.assertFalse((self.releases / ".release.lock").exists())
        recovered = self.run_manager("cleanup")
        self.assertEqual(recovered.returncode, 0, recovered.stdout + recovered.stderr)
        with contextlib.closing(sqlite3.connect(database)) as connection:
            self.assertEqual(connection.execute("SELECT status FROM package_lifecycle_jobs").fetchone()[0], "interrupted")

    @unittest.skipUnless(os.name == "posix", "requires POSIX advisory locks")
    def test_shared_maintenance_lock_is_acquired_before_release_lock(self):
        import fcntl

        shared_lock = self.data / ".snapshot.lock"
        with shared_lock.open("a+b") as held:
            fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
            result = self.run_manager(
                "deploy", "--dry-run", "--offline",
                AETHERFLOW_MAINTENANCE_LOCK_PATH=str(shared_lock),
                SNAPSHOT_TIMEOUT="1",
            )
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Could not acquire maintenance lock", result.stdout + result.stderr)
        self.assertFalse((self.dry / "releases" / ".release.lock").exists())
        self.assertFalse(self.current.exists())

    def test_env_file_db_path_wins_over_data_dir_and_unit(self):
        env_db = self.root / "live" / "from-env.sqlite"
        other_db = self.root / "live" / "from-aether.sqlite"
        unit_db = self.root / "live" / "from-unit.sqlite"
        fhs_db = self.data / "aetherflow.sqlite"
        legacy_db = self.legacy_root / "backend" / "data" / "aetherflow.sqlite"
        for path, marker in (
            (env_db, "env"), (other_db, "aether"), (unit_db, "unit"),
            (fhs_db, "fhs"), (legacy_db, "legacy"),
        ):
            self.write_db(path, marker)
        self.env_file.write_text(
            "# comment\nexport UNRELATED=1\n"
            f'DB_PATH="{env_db}"\n'
            f"AETHERFLOW_DB_PATH='{other_db}'\n"
        )
        result = self.run_manager(
            "deploy", "--dry-run", "--offline",
            TEST_UNIT_ENV=f"Environment=DB_PATH={unit_db} AETHERFLOW_DB_PATH={other_db}",
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"Resolved database path: {env_db} (source: env-file:{self.env_file}:DB_PATH)", result.stdout)
        self.assertIn("Snapshot integrity check PASSED", result.stdout)
        self.assertEqual(self.marker(self.snapshot()), "env")
        self.assertEqual(self.marker(fhs_db), "fhs")
        self.assertEqual(self.marker(legacy_db), "legacy")
        integrity = subprocess.run(
            [self.real_sqlite, str(self.snapshot()), "PRAGMA integrity_check;"],
            check=True, capture_output=True, text=True,
        )
        self.assertEqual(integrity.stdout.strip(), "ok")


    def test_unit_environment_fallback(self):
        unit_db = self.root / "live" / "from-unit.sqlite"
        other_db = self.root / "live" / "from-aether.sqlite"
        fhs_db = self.data / "aetherflow.sqlite"
        self.write_db(unit_db, "unit")
        self.write_db(other_db, "aether")
        self.write_db(fhs_db, "fhs")
        self.env_file.write_text("# no database path\nexport OTHER=1\n")
        result = self.run_manager(
            "deploy", "--dry-run", "--offline",
            TEST_UNIT_ENV=f'Environment=GIN_MODE=release DB_PATH="{unit_db}" AETHERFLOW_DB_PATH={other_db}',
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"Resolved database path: {unit_db} (source: systemd:aetherflow-api:DB_PATH)", result.stdout)
        self.assertEqual(self.marker(self.snapshot()), "unit")
        self.assertEqual(self.marker(fhs_db), "fhs")


    def test_bad_snapshot_aborts_before_symlink_swap(self):
        live_db = self.root / "live" / "from-env.sqlite"
        self.write_db(live_db, "env")
        self.env_file.write_text(f"DB_PATH={live_db}\n")
        self.write_executable(self.mock / "sqlite3", SQLITE_WRAPPER)
        result = self.run_manager("deploy", "--dry-run", "--offline")
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Snapshot integrity check FAILED", result.stdout)
        self.assertIn("Aborting before symlink swap", result.stdout)
        self.assertFalse(self.current.exists())
        self.assertFalse((self.dry / "current").exists())


    def prepare_live_units(self):
        (self.units / "aetherflow-api.service").write_text("LIVE-UNIT\n")
        (self.units / "aetherflow-runner.service").write_text("LIVE-RUNNER\n")

    def test_health_probe_accepts_rust_ready_body_and_keeps_units(self):
        live_db = self.root / "live" / "from-env.sqlite"
        self.write_db(live_db, "env")
        self.env_file.write_text(f"DB_PATH={live_db}\n")
        self.prepare_live_units()
        previous = self.releases / "100"
        previous.mkdir()
        (previous / "aetherflow-api").write_text("previous")
        self.current.symlink_to(previous)
        body = '{\n  "uptime" : "0.0s" ,\n  "redis" : "disabled" ,\n  "database" : "ok" ,\n  "status" : "ready"\n}\n'
        result = self.run_manager("deploy", "--channel", "stable", TEST_HEALTH_BODY=body)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Health probe PASSED", result.stdout)
        self.assertIn("status=ready", result.stdout)
        self.assertIn("SHA-256 OK", result.stdout)
        self.assertEqual((self.units / "aetherflow-api.service").read_text(), "LIVE-UNIT\n")
        self.assertEqual((self.units / "aetherflow-runner.service").read_text(), "LIVE-RUNNER\n")
        self.assertIn("Keeping installed systemd unit", result.stdout)
        self.assertIn("systemctl restart aetherflow-api.service", self.commands.read_text())
        self.assertTrue(self.current.is_symlink())
        self.assertNotEqual(self.current.resolve(), previous.resolve())
        self.assertEqual((self.current / "web/dist/index.html").read_bytes(), b"<html>app</html>")
        self.assertEqual((self.current / "web/dist/app.wasm").read_bytes(), b"wasm")
        self.assertEqual((self.current / "web/dist/index.html").stat().st_mode & 0o777, 0o644)
        self.assertFalse((self.current / "af").exists())
        self.assertFalse((self.current / "speedtest-backend").exists())
        self.assertFalse((self.current / "af-transcode").exists())
        for relpath, expected_bytes in (
            ("bin/af", b"cli-fixture"),
            ("bin/speedtest-backend", b"speedtest-fixture"),
            ("bin/af-transcode", b"transcode-fixture"),
            ("plugins/telemetry-inspector/backend/hooks/start.sh", b"#!/usr/bin/env bash\nexit 0\n"),
        ):
            companion = self.current / relpath
            self.assertEqual(companion.read_bytes(), expected_bytes)
            self.assertEqual(companion.stat().st_mode & 0o777, 0o755)
        self.assertEqual(
            (self.current / "plugins/telemetry-inspector/plugin.manifest.json").stat().st_mode & 0o777,
            0o644,
        )
        self.assertEqual(self.marker(self.snapshot()), "env")

        # Standalone Bash fallback defaults to /health/ready when neither env nor config sets HEALTH_ENDPOINT.
        standalone_conf = self.root / "standalone.conf"
        standalone_conf.write_text("# no HEALTH_ENDPOINT override\n")
        self.commands.write_text("")
        standalone_body = (
            '{"database":"ok","runner":"ok","redis":"disabled","status":"ready","uptime":"0.1s","version":"v4.0.0"}\n'
        )
        default_res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            "--config",
            str(standalone_conf),
            HEALTH_ENDPOINT=None,
            TEST_HEALTH_BODY=standalone_body,
        )
        self.assertEqual(default_res.returncode, 0, default_res.stdout + default_res.stderr)
        self.assertIn("Health probe PASSED", default_res.stdout)
        default_commands = self.commands.read_text()
        self.assertIn("http://127.0.0.1:8080/health/ready", default_commands)
        self.assertNotIn("/api/v1/system/health", default_commands)

        # Explicit HEALTH_ENDPOINT overrides (env and config) are preserved.
        env_override = "http://127.0.0.1:18080/custom/readiness"
        self.commands.write_text("")
        override_res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            "--config",
            str(standalone_conf),
            HEALTH_ENDPOINT=env_override,
            TEST_ALLOW_HEALTH_URL=env_override,
            TEST_HEALTH_BODY='{"status":"ok"}\n',
        )
        self.assertEqual(override_res.returncode, 0, override_res.stdout + override_res.stderr)
        self.assertIn("Health probe PASSED", override_res.stdout)
        override_commands = self.commands.read_text()
        self.assertIn(env_override, override_commands)
        self.assertNotIn("http://127.0.0.1:8080/health/ready", override_commands)
        self.assertNotIn("/api/v1/system/health", override_commands)

        conf_override = "http://127.0.0.1:18081/conf/readiness"
        override_conf = self.root / "override.conf"
        override_conf.write_text(f'HEALTH_ENDPOINT="{conf_override}"\n')
        self.commands.write_text("")
        conf_res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            "--config",
            str(override_conf),
            HEALTH_ENDPOINT=None,
            TEST_ALLOW_HEALTH_URL=conf_override,
            TEST_HEALTH_BODY=standalone_body,
        )
        self.assertEqual(conf_res.returncode, 0, conf_res.stdout + conf_res.stderr)
        self.assertIn("Health probe PASSED", conf_res.stdout)
        conf_commands = self.commands.read_text()
        self.assertIn(conf_override, conf_commands)
        self.assertNotIn("http://127.0.0.1:8080/health/ready", conf_commands)
        self.assertNotIn("/api/v1/system/health", conf_commands)

    def test_prebuilt_release_without_external_assets_is_rejected_before_swap(self):
        for index, wasm in ((b"", b"wasm"), (b"<html>", b"")):
            with self.subTest(index=index, wasm=wasm):
                self.write_artifact(index=index, wasm=wasm)
                result = self.run_manager("deploy", "--channel", "stable")
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("missing external frontend assets", result.stdout + result.stderr)
                self.assertFalse(self.current.exists())

    def test_archive_permissions_are_normalized_before_swap(self):
        self.prepare_live_units()
        result = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        release = self.current.resolve()
        self.assertEqual(release.stat().st_mode & 0o777, 0o755)
        self.assertEqual((release / "aetherflow-api").stat().st_mode & 0o777, 0o755)
        self.assertEqual(release.stat().st_uid, os.getuid())
        self.assertIn("service access verified", result.stdout)
        self.assertLess(result.stdout.index("service access verified"), result.stdout.index("Atomic Symlink Swap"))

    def test_inaccessible_release_aborts_before_swap(self):
        self.prepare_live_units()
        self.releases.chmod(0o700)
        result = self.run_manager("deploy", "--channel", "stable", TEST_SERVICE_USER="nobody")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Refusing symlink swap", result.stdout)
        self.assertFalse(self.current.exists())
        self.assertNotIn("systemctl restart", self.commands.read_text())


    def test_stable_redirect_must_belong_to_expected_repository(self):
        result = self.run_manager("deploy", "--dry-run", TEST_API_RATE_LIMITED="1", TEST_LATEST_URL="https://example.com/releases/tag/v9.9.9")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("releases/download/", self.commands.read_text())


    def test_failed_probe_restores_preswap_snapshot_of_resolved_db(self):
        live_db = self.root / "live" / "from-env.sqlite"
        self.write_db(live_db, "env")
        self.env_file.write_text(f"DB_PATH={live_db}\n")
        self.prepare_live_units()
        previous = self.releases / "100"
        previous.mkdir()
        (previous / "aetherflow-api").write_text("previous")
        self.current.symlink_to(previous)
        result = self.run_manager(
            "deploy", "--channel", "stable",
            TEST_HEALTH_CODE="503",
            TEST_HEALTH_BODY='{"status":"not_ready","database":"unreachable","redis":"disabled","uptime":"1.0s"}',
            TEST_ROLLBACK_HEALTH_CODE="200",
            TEST_CORRUPT_DB=str(live_db),
        )
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("ROLLBACK COMPLETE", result.stdout)
        self.assertEqual(self.current.resolve(), previous.resolve())
        snapshots = list(self.releases.glob("*/data-snapshot/aetherflow.sqlite.bak"))
        self.assertEqual(len(snapshots), 1)
        self.assertNotIn("/100/data-snapshot/", result.stdout.replace("\\", "/"))
        self.assertIn(f"Database recovery snapshot release: {snapshots[0].parents[1]}", result.stdout)
        self.assertFalse(Path(str(live_db) + "-wal").exists())
        self.assertFalse(Path(str(live_db) + "-shm").exists())
        self.assertEqual(self.marker(live_db), "env")
        self.assertTrue(list(live_db.parent.glob(live_db.name + ".corrupted.*")))
        self.assertIn("systemctl stop aetherflow-api.service aetherflow-runner.service", self.commands.read_text())


    def test_existing_service_owned_sticky_lock_is_not_created_or_truncated(self):
        shared_parent = self.root / "sticky-lock"
        shared_parent.mkdir()
        shared_parent.chmod(0o1770)
        shared_lock = shared_parent / ".snapshot.lock"
        shared_lock.write_bytes(b"preserved lock inode\n")
        shared_lock.chmod(0o660)
        if os.geteuid() == 0:
            os.chown(shared_lock, 65534, 65534)
        original_inode = shared_lock.stat().st_ino
        result = self.run_manager(
            "deploy", "--dry-run", "--offline", "--channel", "experimental",
            AETHERFLOW_MAINTENANCE_LOCK_PATH=str(shared_lock),
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(shared_lock.stat().st_ino, original_inode)
        self.assertEqual(shared_lock.read_bytes(), b"preserved lock inode\n")
        self.assertIn("channel: nightly", result.stdout.lower())

    def test_nightly_channel_resolves_versioned_v4_release(self):
        live_db = self.root / "live" / "from-env.sqlite"
        self.write_db(live_db, "env")
        self.env_file.write_text(f"DB_PATH={live_db}\n")
        self.write_artifact(version=b"v4.0.0-nightly.123.1\n")
        releases_json = (
            '[{"tag_name":"v4.0.0-experimental","draft":false,"prerelease":true,"target_commitish":"experimental"},'
            '{"tag_name":"v4.0.0-nightly.124.1","draft":true,"prerelease":true,"target_commitish":"ignored"},'
            '{"tag_name":"v4.0.0-nightly.123.1","draft":false,"prerelease":true,"target_commitish":"abc1234"},'
            '{"tag_name":"v3.2.7","draft":false,"prerelease":false,"target_commitish":"master"}]'
        )
        result = self.run_manager(
            "deploy", "--channel", "nightly", "--dry-run",
            TEST_RELEASES_JSON=releases_json,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Resolved release tag v4.0.0-nightly.123.1 for channel nightly.", result.stdout)
        self.assertIn("releases/download/v4.0.0-nightly.123.1/aetherflow-linux-amd64.tar.gz", self.commands.read_text())

    def prepare_rejected_snapshot_rollback(self):
        database_path = self.data / "aetherflow.sqlite"
        previous = self.releases / "100"
        snapshot_dir = previous / "data-snapshot"
        snapshot_dir.mkdir(parents=True)
        self.write_db(snapshot_dir / "aetherflow.sqlite.bak", "verified golden fixture")
        snapshot_digest = hashlib.sha256((snapshot_dir / "aetherflow.sqlite.bak").read_bytes()).hexdigest()
        (snapshot_dir / "MANIFEST.sha256").write_text(snapshot_digest + "  aetherflow.sqlite.bak\n")
        self.current.symlink_to(previous)
        (self.releases / ".previous_release").write_text(str(previous))
        self.env_file.write_text(f"DB_PATH={database_path}\n")
        for suffix in ("", "-wal", "-shm"):
            Path(f"{database_path}{suffix}").write_bytes(f"corrupt fixture {suffix}".encode())
        return database_path, snapshot_dir

    def test_corrupt_lifecycle_journal_on_python310_only_allows_explicit_rollback(self):
        import sqlite3
        import sys
        database = self.data / "lifecycle.sqlite"
        with contextlib.closing(sqlite3.connect(database)) as connection, connection:
            connection.execute("CREATE TABLE package_lifecycle_jobs (status TEXT)")
            connection.execute("INSERT INTO package_lifecycle_jobs VALUES ('completed')")
            connection.commit()
            root_page = connection.execute("SELECT rootpage FROM sqlite_master WHERE name='package_lifecycle_jobs'").fetchone()[0]
            page_size = connection.execute("PRAGMA page_size").fetchone()[0]
        content = bytearray(database.read_bytes())
        content[(root_page - 1) * page_size] = 255
        database.write_bytes(content)
        script = SCRIPT.read_text().split('check_package_lifecycle_reservations() {', 1)[1].split("<<'PY'\n", 1)[1].split("\nPY\n", 1)[0]
        # Match the Python 3.10 surface: neither constants nor exception codes.
        compatibility = textwrap.dedent("""\
            import sqlite3
            for name in ("SQLITE_CORRUPT", "SQLITE_NOTADB"):
                if hasattr(sqlite3, name): delattr(sqlite3, name)
            class LegacyConnection(sqlite3.Connection):
                def execute(self, *args, **kwargs):
                    try:
                        return super().execute(*args, **kwargs)
                    except sqlite3.DatabaseError as error:
                        for name in ("sqlite_errorcode", "sqlite_errorname"):
                            if hasattr(error, name): delattr(error, name)
                        raise
            real_connect = sqlite3.connect
            sqlite3.connect = lambda *args, **kwargs: real_connect(*args, **kwargs, factory=LegacyConnection)
        """)
        for command, unavailable, expected in [("rollback", False, 0), ("deploy", False, 1), ("rollback", True, 1)]:
            with self.subTest(command=command, unavailable=unavailable):
                before = database.read_bytes()
                prelude = compatibility
                if unavailable:
                    prelude += 'def unavailable(*args, **kwargs): raise sqlite3.OperationalError("unable to open database file")\nsqlite3.connect = unavailable\n'
                result = subprocess.run([sys.executable, "-c", prelude + script, str(database), command], capture_output=True, text=True)
                self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                self.assertNotIn("AttributeError", result.stderr)
                self.assertEqual(database.read_bytes(), before)


    def test_rejected_rollback_snapshots_fail_without_restarting_writers(self):
        import json

        database_path, snapshot_dir = self.prepare_rejected_snapshot_rollback()
        manifest = snapshot_dir / "MANIFEST.sha256"
        valid_manifest = manifest.read_text()
        for attempt, invalid_manifest in enumerate((None, "0" * 64 + "  aetherflow.sqlite.bak\n", valid_manifest * 2)):
            with self.subTest(manifest=invalid_manifest):
                if invalid_manifest is None:
                    manifest.unlink(missing_ok=True)
                else:
                    manifest.write_text(invalid_manifest)
                self.commands.write_text("")
                receipt_path = self.root / f"rollback-status-{attempt}.json"
                result = self.run_manager(
                    "rollback", "--job-status-file", str(receipt_path),
                    "--job-unit", "aetherflow-self-update-rollback-stable-deadbeef.service",
                )
                self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
                self.assertNotIn("ROLLBACK COMPLETE", result.stdout)
                self.assertNotIn("systemctl restart", self.commands.read_text())
                self.assertIn("systemctl stop aetherflow-api.service aetherflow-runner.service", self.commands.read_text())
                for suffix in ("", "-wal", "-shm"):
                    self.assertEqual(Path(f"{database_path}{suffix}").read_bytes(), f"corrupt fixture {suffix}".encode())
                receipt = json.loads(receipt_path.read_text())
                self.assertEqual(receipt["status"], "failed")
                self.assertEqual(receipt["exit_code"], 4)
                self.assertFalse(receipt["success"])
                self.assertIn("Database recovery failed", receipt["error"])

    def test_failed_writer_stop_prevents_snapshot_replacement_and_success(self):
        database_path, _ = self.prepare_rejected_snapshot_rollback()
        result = self.run_manager("rollback", TEST_FAIL_DATABASE_STOP="1")
        self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
        self.assertIn("writer quiescence also failed", result.stdout)
        self.assertNotIn("ROLLBACK COMPLETE", result.stdout)
        self.assertNotIn("systemctl restart", self.commands.read_text())
        for suffix in ("", "-wal", "-shm"):
            self.assertEqual(Path(f"{database_path}{suffix}").read_bytes(), f"corrupt fixture {suffix}".encode())


    def test_archive_deploy_symlink_attack_is_rejected_before_extraction(self):
        outside_dir = self.root / "outside-victim"
        outside_dir.mkdir(parents=True)
        victim_file = outside_dir / "release-manager.sh"
        victim_file.write_text("UNTOUCHED-VICTIM\n")

        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
            api_info = tarfile.TarInfo("aetherflow-api")
            api_payload = b"#!/bin/bash\necho aetherflow-api\n"
            api_info.size = len(api_payload)
            api_info.mode = 0o755
            archive.addfile(api_info, io.BytesIO(api_payload))

            sym_info = tarfile.TarInfo("deploy")
            sym_info.type = tarfile.SYMTYPE
            sym_info.linkname = str(outside_dir)
            archive.addfile(sym_info)

        data = buffer.getvalue()
        (self.root / "artifact.tar.gz").write_bytes(data)
        digest = hashlib.sha256(data).hexdigest()
        (self.root / "SHA256SUMS").write_text(digest + "  aetherflow-linux-amd64.tar.gz\n")

        result = self.run_manager("deploy", "--channel", "stable")
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Archive security validation failed", result.stdout + result.stderr)
        self.assertEqual(victim_file.read_text(), "UNTOUCHED-VICTIM\n")
        self.assertFalse(self.current.exists())

    def test_prebuilt_pull_failure_fails_closed_without_source_build_fallback(self):
        (self.root / "SHA256SUMS").write_text("0" * 64 + "  aetherflow-linux-amd64.tar.gz\n")
        result = self.run_manager("deploy", "--channel", "stable")
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Refusing implicit source-build fallback", result.stdout + result.stderr)
        self.assertNotIn("Building single-binary release from source", result.stdout + result.stderr)
        self.assertFalse(self.current.exists())

    def test_root_isolation_rejects_escaping_config_and_persists_status_receipt(self):
        import json
        status_file = self.root / "job-status-fail.json"
        bad_conf = self.root / "bad.conf"
        bad_conf.write_text('RELEASES_DIR="/opt/AetherFlow/releases"\n')
        result = self.run_manager(
            "deploy",
            "--root",
            str(self.root),
            "--config",
            str(bad_conf),
            "--job-status-file",
            str(status_file),
            "--job-unit",
            "aetherflow-self-update-123.service",
        )
        self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
        self.assertIn("escapes isolated release root", result.stdout + result.stderr)
        receipt = json.loads(status_file.read_text())
        self.assertEqual(receipt["status"], "failed")
        self.assertTrue(receipt["completed"])
        self.assertFalse(receipt["success"])
        self.assertEqual(receipt["exit_code"], 4)
        self.assertEqual(receipt["job_unit"], "aetherflow-self-update-123.service")

        ok_status_file = self.root / "job-status-ok.json"
        ok_result = self.run_manager(
            "deploy",
            "--dry-run",
            "--offline",
            "--job-status-file",
            str(ok_status_file),
            "--job-unit",
            "aetherflow-self-update-456.service",
        )
        self.assertEqual(ok_result.returncode, 0, ok_result.stdout + ok_result.stderr)
        ok_receipt = json.loads(ok_status_file.read_text())
        self.assertEqual(ok_receipt["status"], "succeeded")
        self.assertTrue(ok_receipt["completed"])
        self.assertTrue(ok_receipt["success"])
        self.assertEqual(ok_receipt["exit_code"], 0)

    def test_maintenance_lock_enforces_0660_and_rejects_symlink(self):
        result = self.run_manager("cleanup", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        lock_file = self.dry / "data" / ".snapshot.lock"
        self.assertTrue(lock_file.is_file())
        self.assertFalse(lock_file.is_symlink())
        self.assertEqual(lock_file.stat().st_mode & 0o777, 0o660)

        lock_file.unlink()
        victim = self.root / "symlink-lock-target"
        victim.write_text("victim\n")
        lock_file.symlink_to(victim)
        sym_res = self.run_manager("cleanup", "--dry-run")
        self.assertNotEqual(sym_res.returncode, 0, sym_res.stdout + sym_res.stderr)
        self.assertIn("symbolic link", sym_res.stdout + sym_res.stderr)

    def test_conf_file_is_parsed_without_shell_execution_and_unescapes_quotes(self):
        pwned_marker = self.root / "pwned-by-conf"
        malicious_conf = self.root / "malicious.conf"
        malicious_conf.write_text(f'GIT_BRANCH="$(touch {pwned_marker})"\n')
        bad_res = self.run_manager(
            "deploy", "--dry-run", "--offline", "--config", str(malicious_conf)
        )
        self.assertEqual(bad_res.returncode, 4, bad_res.stdout + bad_res.stderr)
        self.assertFalse(pwned_marker.exists())

        escaped_conf = self.root / "escaped.conf"
        escaped_conf.write_text('GIT_BRANCH="feat/quote\\"slash\\\\dollar\\$end"\n')
        ok_res = self.run_manager(
            "deploy", "--dry-run", "--offline", "--config", str(escaped_conf)
        )
        self.assertEqual(ok_res.returncode, 0, ok_res.stdout + ok_res.stderr)

    def test_isolated_root_rejects_live_systemd_without_disposable_guest_and_contains_cli_bin(self):
        live_res = self.run_manager(
            "deploy",
            "--root",
            str(self.root),
            "--channel",
            "stable",
        )
        self.assertEqual(live_res.returncode, 4, live_res.stdout + live_res.stderr)
        self.assertIn(
            "AETHERFLOW_ALLOW_ISOLATED_SYSTEMD_LIFECYCLE=1",
            live_res.stdout + live_res.stderr,
        )
        self.assertNotIn("systemctl ", self.commands.read_text())

        dry_res = self.run_manager(
            "deploy",
            "--root",
            str(self.root),
            "--dry-run",
            "--offline",
        )
        self.assertEqual(dry_res.returncode, 0, dry_res.stdout + dry_res.stderr)
        self.assertTrue((self.dry / "usr" / "local" / "bin" / "af").is_symlink())


    def test_symlinked_systemd_unit_is_refused(self):
        self.prepare_live_units()
        (self.units / "aetherflow-api.service").unlink()
        victim = self.root / "unit-symlink-victim"
        victim.write_text("UNTOUCHED\n")
        (self.units / "aetherflow-api.service").symlink_to(victim)
        result = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
        self.assertIn("Refusing symlinked systemd unit path", result.stdout + result.stderr)
        self.assertEqual(victim.read_text(), "UNTOUCHED\n")


    def test_lifecycle_admission_uses_read_only_sqlite_unless_reaping_stale_lease(self):
        import sqlite3
        import sys

        database = self.data / "readonly-check.sqlite"
        with contextlib.closing(sqlite3.connect(database)) as connection, connection:
            connection.execute("CREATE TABLE package_lifecycle_jobs(package_id TEXT,job_id TEXT,action TEXT,status TEXT,started_at TEXT,finished_at TEXT,owner_id TEXT)")
            connection.execute("INSERT INTO package_lifecycle_jobs VALUES ('fixture','job','update','completed','now','later','owner')")
        script = SCRIPT.read_text().split('check_package_lifecycle_reservations() {', 1)[1].split("<<'PY'\n", 1)[1].split("\nPY\n", 1)[0]
        prelude = textwrap.dedent("""\
            import sqlite3
            real_connect = sqlite3.connect
            modes = []
            def spying_connect(database, *args, **kwargs):
                modes.append(str(database))
                assert "?mode=rw" not in str(database), f"unexpected rw connect: {database}"
                return real_connect(database, *args, **kwargs)
            sqlite3.connect = spying_connect
        """)
        result = subprocess.run([sys.executable, "-c", prelude + script, str(database), "deploy"], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_v4_provenance_verification_fails_closed_when_unattested(self):
        self.write_db(self.data / "aetherflow.sqlite", "live-marker")
        missing_bundle = self.root / "empty-attestations.json"
        missing_bundle.write_text('{"attestations": []}\n')
        for tag, channel, prerelease in (
            ("v4.0.0", "stable", "false"),
            ("v5.0.0", "stable", "false"),
            ("v5.0.0-nightly.1.1", "nightly", "true"),
        ):
            with self.subTest(tag=tag):
                self.write_artifact(version=(tag + "\n").encode())
                releases_json = f'[{{"tag_name":"{tag}","draft":false,"prerelease":{prerelease},"target_commitish":"main"}}]'
                result = self.run_manager(
                    "deploy",
                    "--channel",
                    channel,
                    AETHERFLOW_SKIP_PROVENANCE_VERIFY="0",
                    AETHERFLOW_PROVENANCE_BUNDLE_FILE=str(missing_bundle),
                    TEST_RELEASES_JSON=releases_json,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Sigstore build provenance verification FAILED", result.stdout + result.stderr)
                self.assertFalse(self.current.exists())
        # Pre-v4 downgrade tags must fail closed before download
        v3_res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            AETHERFLOW_SKIP_PROVENANCE_VERIFY="0",
            TEST_RELEASES_JSON='[{"tag_name":"v3.99.0","draft":false,"prerelease":false,"target_commitish":"main"}]',
        )
        self.assertNotEqual(v3_res.returncode, 0)
        self.assertFalse(self.current.exists())
        # Staging directory must be cleaned up on verification failure
        leftover_staging = list(self.releases.glob(".staging.*"))
        self.assertEqual(leftover_staging, [])


    def test_deploy_refuses_symlinked_transcode_shim_and_parent_dir(self):
        self.prepare_live_units()
        shim_path = self.root / "usr" / "lib" / "aetherflow" / "transcode" / "ffmpeg"
        shim_path.parent.mkdir(parents=True)

        # 1. Symlink at shim file is refused without modifying victim or restarting API.
        victim = self.root / "shim-symlink-victim"
        victim.write_bytes(b"UNTOUCHED-VICTIM")
        shim_path.symlink_to(victim)
        file_res = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(file_res.returncode, 4, file_res.stdout + file_res.stderr)
        self.assertIn("Refusing symlinked transcode shim path", file_res.stdout + file_res.stderr)
        self.assertTrue(shim_path.is_symlink())
        self.assertEqual(victim.read_bytes(), b"UNTOUCHED-VICTIM")
        self.assertNotIn("systemctl restart aetherflow-api.service", self.commands.read_text())

        # 2. Symlink at parent transcode directory is also refused.
        outside_dir = self.root / "outside-transcode-dir"
        outside_dir.mkdir()
        outside_ffmpeg = outside_dir / "ffmpeg"
        outside_ffmpeg.write_bytes(b"OUTSIDE-VICTIM")
        shutil.rmtree(shim_path.parent)
        shim_path.parent.symlink_to(outside_dir)
        self.commands.write_text("")
        # Clean unfinished recovery journal from previous refusal before starting fresh deploy.
        (self.releases / ".recovery_state.json").unlink(missing_ok=True)
        dir_res = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(dir_res.returncode, 4, dir_res.stdout + dir_res.stderr)
        self.assertIn("Refusing symlinked transcode shim path", dir_res.stdout + dir_res.stderr)
        self.assertEqual(outside_ffmpeg.read_bytes(), b"OUTSIDE-VICTIM")
        self.assertNotIn("systemctl restart aetherflow-api.service", self.commands.read_text())

    def test_deploy_reconciles_silo_transcode_dropin_worker_and_tmpfiles(self):
        self.prepare_live_units()
        header, _ = _parse_rust_peer_managed_headers()
        shim_path = self.root / "usr" / "lib" / "aetherflow" / "transcode" / "ffmpeg"
        shim_path.parent.mkdir(parents=True, exist_ok=True)
        shim_path.write_bytes(b"old-shim-bin")
        shim_path.chmod(0o755)

        # Legacy transcode.env under /etc/aetherflow/transcode.env
        legacy_env = self.env_dir / "transcode.env"
        legacy_env.write_text("AF_TRANSCODE_WORKER_MAX_JOBS=6\n")

        # Legacy managed tmpfiles rule with old jellyfin group
        tmpfiles_dir = self.env_dir.parent / "tmpfiles.d"
        tmpfiles_dir.mkdir(parents=True, exist_ok=True)
        dispatcher_tf = tmpfiles_dir / "aetherflow-transcode.conf"
        dispatcher_tf.write_text(
            f"{header}\nd /run/aetherflow-transcode 0750 aetherflow jellyfin -\n"
        )

        # Managed Silo drop-in (Silo-only host: no jellyfin.service.d)
        silo_dir = self.units / "af-silo.service.d"
        silo_dir.mkdir(parents=True, exist_ok=True)
        silo_conf = silo_dir / "20-aetherflow-transcode.conf"
        silo_conf.write_text(
            f"{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
        )

        # Managed worker unit with fallback af-transcode user and old release-epoch ExecStart
        worker_unit = self.units / "af-transcode-worker.service"
        worker_unit.write_text(
            f"{header}\n[Service]\nUser=af-transcode\nGroup=af-transcode\n"
            f"ExecStart=/opt/AetherFlow/releases/old/bin/af-transcode worker\n"
        )

        # Legacy API drop-in still carrying SupplementaryGroups=jellyfin
        api_dir = self.units / "aetherflow-api.service.d"
        api_dir.mkdir(parents=True, exist_ok=True)
        api_conf = api_dir / "20-aetherflow-transcode.conf"
        api_conf.write_text(
            f"{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
            f"SupplementaryGroups=jellyfin\n"
        )

        # Existing /run/aetherflow-transcode with loose 0755 mode must tighten to 0750
        runtime_dir = self.root / "run" / "aetherflow-transcode"
        runtime_dir.mkdir(parents=True, exist_ok=True)
        runtime_dir.chmod(0o755)

        res = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(runtime_dir.stat().st_mode & 0o777, 0o750)

        # 1. Migrated transcode.env preserves operator settings with 0640 mode
        new_env = self.env_dir.parent / "aetherflow-transcode" / "transcode.env"
        self.assertTrue(new_env.is_file())
        self.assertEqual(new_env.read_text(), "AF_TRANSCODE_WORKER_MAX_JOBS=6\n")
        self.assertEqual(new_env.stat().st_mode & 0o777, 0o640)

        # 2. Dispatcher + Silo tmpfiles reconciled to af-transcode / silo:silo
        self.assertEqual(
            dispatcher_tf.read_text(),
            f"{header}\nd /run/aetherflow-transcode 0750 aetherflow af-transcode -\n",
        )
        silo_tf = tmpfiles_dir / "aetherflow-transcode-silo.conf"
        self.assertEqual(
            silo_tf.read_text(),
            f"{header}\nd /var/cache/silo/af-tmp 0750 silo silo -\n",
        )

        # 3. Silo drop-in + env file reconciled; Jellyfin drop-in NOT created
        silo_env = silo_dir / "20-aetherflow-transcode.env"
        self.assertTrue(silo_env.is_file())
        silo_env_text = silo_env.read_text()
        self.assertTrue(silo_env_text.startswith(header))
        self.assertIn(f"SILO_FFMPEG_PATH={shim_path}\n", silo_env_text)
        self.assertIn("TMPDIR=/var/cache/silo/af-tmp\n", silo_env_text)

        silo_conf_text = silo_conf.read_text()
        self.assertIn("SupplementaryGroups=af-transcode\n", silo_conf_text)
        self.assertIn(
            "ReadWritePaths=-/run/aetherflow-transcode -/var/cache/silo/af-tmp\n",
            silo_conf_text,
        )
        self.assertIn(
            "EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n",
            silo_conf_text,
        )
        self.assertIn("20-aetherflow-transcode.env\n", silo_conf_text)
        self.assertFalse((self.units / "jellyfin.service.d").exists())

        # 4. Worker unit keeps User=af-transcode, Group=af-transcode, no jellyfin group,
        #    and includes all registered app cache roots in base ReadWritePaths
        worker_text = worker_unit.read_text()
        self.assertIn("User=af-transcode\n", worker_text)
        self.assertIn("Group=af-transcode\n", worker_text)
        self.assertIn("SupplementaryGroups=render video af-transcode\n", worker_text)
        self.assertIn("PrivateNetwork=yes\n", worker_text)
        self.assertIn("RestrictAddressFamilies=AF_UNIX\n", worker_text)
        self.assertNotIn("SupplementaryGroups=render video af-transcode jellyfin", worker_text)
        self.assertIn(
            "ReadWritePaths=-/run/aetherflow-transcode-worker -/var/cache/jellyfin -/var/cache/silo\n",
            worker_text,
        )
        self.assertIn("StartLimitIntervalSec=120\n", worker_text)
        self.assertIn("StartLimitBurst=5\n", worker_text)
        self.assertIn("SyslogIdentifier=af-transcode-worker\n", worker_text)
        self.assertIn(f"ExecStart={self.current}/bin/af-transcode worker\n", worker_text)

        # 5. API drop-in migrated from jellyfin to af-transcode
        api_text = api_conf.read_text()
        self.assertIn("SupplementaryGroups=af-transcode\n", api_text)
        self.assertNotIn("SupplementaryGroups=jellyfin", api_text)
        self.assertIn(
            "ReadWritePaths=-/run/aetherflow-transcode -/run/aetherflow-transcode-worker\n",
            api_text,
        )

        # 6. Symlinked Silo drop-in fails closed without modifying target
        victim = self.root / "silo-dropin-victim"
        victim.write_text("UNTOUCHED\n")
        silo_conf.unlink()
        silo_conf.symlink_to(victim)
        self.commands.write_text("")
        sym_res = self.run_manager("deploy", "--channel", "stable")
        self.assertNotEqual(sym_res.returncode, 0, sym_res.stdout + sym_res.stderr)
        self.assertIn("Refusing symlinked peer transcode path", sym_res.stdout + sym_res.stderr)
        self.assertEqual(victim.read_text(), "UNTOUCHED\n")

    def test_peer_managed_header_contract_matches_rust_ssot(self):
        rust_canonical, rust_legacy = _parse_rust_peer_managed_headers()
        shell_canonical, shell_legacy = _parse_shell_peer_managed_headers()
        self.assertEqual(shell_canonical, rust_canonical)
        self.assertEqual(shell_legacy, rust_legacy)
        self.assertNotEqual(rust_canonical, rust_legacy)

        crates_dir = ROOT / "backend-rs" / "crates"
        ssot_path = PEER_MANAGED_RS.resolve()
        dup_const_re = re.compile(
            r'\b(?:pub(?:\([^)]*\))?\s+)?const\s+PEER_MANAGED_HEADER\s*:\s*&str\s*='
        )
        duplicates = []
        for rs_file in sorted(crates_dir.rglob("*.rs")):
            if "target" in rs_file.parts or rs_file.resolve() == ssot_path:
                continue
            if dup_const_re.search(rs_file.read_text(encoding="utf-8")):
                duplicates.append(str(rs_file.relative_to(ROOT)))
        self.assertEqual(
            duplicates,
            [],
            f"Duplicate PEER_MANAGED_HEADER definitions outside {PEER_MANAGED_RS.relative_to(ROOT)}: {duplicates}",
        )

        # No Rust file outside the af-models module may spell either header out.
        literal_copies = []
        for rs_file in sorted(crates_dir.rglob("*.rs")):
            if "target" in rs_file.parts or rs_file.resolve() == ssot_path:
                continue
            text = rs_file.read_text(encoding="utf-8")
            if rust_canonical in text or rust_legacy in text:
                literal_copies.append(str(rs_file.relative_to(ROOT)))
        self.assertEqual(
            literal_copies,
            [],
            f"Header literals outside {PEER_MANAGED_RS.relative_to(ROOT)}; use af_models::peer_managed: {literal_copies}",
        )

        # The shell defines each header exactly once and spells it nowhere else.
        script_text = SCRIPT.read_text(encoding="utf-8")
        for name in ("AF_PEER_MANAGED_HEADER", "AF_LEGACY_PEER_TRANSCODE_MANAGED_HEADER"):
            self.assertEqual(
                len(re.findall(rf"^\s*(?:local\s+|readonly\s+|declare\s+\S+\s+)?{name}=", script_text, flags=re.MULTILINE)),
                1,
                f"{name} must be assigned exactly once in {SCRIPT.relative_to(ROOT)}",
            )
        stray_literals = [
            (lineno, line)
            for lineno, line in enumerate(script_text.splitlines(), start=1)
            if "Managed by AetherFlow" in line
            and not line.startswith(("AF_PEER_MANAGED_HEADER=", "AF_LEGACY_PEER_TRANSCODE_MANAGED_HEADER="))
        ]
        self.assertEqual(
            stray_literals,
            [],
            f"Managed-header literal outside the AF_*_HEADER assignments in {SCRIPT.relative_to(ROOT)}: {stray_literals}",
        )

    def test_deploy_reconciles_canonical_header_transcode_and_recovers_enabled_worker(self):
        self.prepare_live_units()
        canonical_header, _ = _parse_rust_peer_managed_headers()
        shim_path = self.root / "usr" / "lib" / "aetherflow" / "transcode" / "ffmpeg"
        shim_path.parent.mkdir(parents=True, exist_ok=True)
        shim_path.write_bytes(b"old-shim-bin")
        shim_path.chmod(0o755)

        legacy_env = self.env_dir / "transcode.env"
        legacy_env.write_text("AF_TRANSCODE_WORKER_MAX_JOBS=4\n")

        # Worker unit with canonical header and ExecStart pointing at a pruned release path.
        worker_unit = self.units / "af-transcode-worker.service"
        worker_unit.write_text(
            f"{canonical_header}\n[Unit]\nDescription=AetherFlow Peer Transcode Worker\n"
            f"[Service]\nUser=jellyfin\nGroup=jellyfin\n"
            f"ExecStart=/opt/AetherFlow/releases/1775000000/bin/af-transcode worker\n"
        )

        # API and runner drop-ins in old shape (old env path + SupplementaryGroups=jellyfin).
        api_dir = self.units / "aetherflow-api.service.d"
        api_dir.mkdir(parents=True, exist_ok=True)
        api_conf = api_dir / "20-aetherflow-transcode.conf"
        api_conf.write_text(
            f"{canonical_header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
            f"SupplementaryGroups=jellyfin\n"
        )

        runner_dir = self.units / "aetherflow-runner.service.d"
        runner_dir.mkdir(parents=True, exist_ok=True)
        runner_conf = runner_dir / "20-aetherflow-transcode.conf"
        runner_conf.write_text(
            f"{canonical_header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
            f"SupplementaryGroups=jellyfin\n"
        )

        # Jellyfin drop-in with canonical header and no 20-aetherflow-transcode.env yet.
        jf_dir = self.units / "jellyfin.service.d"
        jf_dir.mkdir(parents=True, exist_ok=True)
        jf_conf = jf_dir / "20-aetherflow-transcode.conf"
        jf_conf.write_text(
            f"{canonical_header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
            f"Environment=JELLYFIN_FFMPEG=/usr/lib/aetherflow/transcode/ffmpeg\n"
        )
        jf_env = jf_dir / "20-aetherflow-transcode.env"
        self.assertFalse(jf_env.exists())

        res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_TRANSCODE_WORKER_ACTIVE="0",
            TEST_TRANSCODE_WORKER_ENABLED="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        worker_text = worker_unit.read_text()
        self.assertEqual(worker_text.splitlines()[0], canonical_header)
        self.assertIn("StartLimitIntervalSec=120\n", worker_text)
        self.assertIn("StartLimitBurst=5\n", worker_text)
        self.assertIn("SyslogIdentifier=af-transcode-worker\n", worker_text)
        self.assertIn(f"ExecStart={self.current}/bin/af-transcode worker\n", worker_text)
        self.assertNotIn("1775000000", worker_text)

        self.assertTrue(jf_env.is_file())
        jf_env_text = jf_env.read_text()
        self.assertEqual(jf_env_text.splitlines()[0], canonical_header)
        self.assertIn(f"JELLYFIN_FFMPEG_OPT=--ffmpeg={shim_path}\n", jf_env_text)

        jf_conf_text = jf_conf.read_text()
        self.assertEqual(jf_conf_text.splitlines()[0], canonical_header)
        self.assertIn("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n", jf_conf_text)
        self.assertIn("SupplementaryGroups=af-transcode\n", jf_conf_text)
        self.assertIn("20-aetherflow-transcode.env\n", jf_conf_text)

        api_text = api_conf.read_text()
        self.assertEqual(api_text.splitlines()[0], canonical_header)
        self.assertIn("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n", api_text)
        self.assertIn("SupplementaryGroups=af-transcode\n", api_text)
        self.assertNotIn("SupplementaryGroups=jellyfin", api_text)

        runner_text = runner_conf.read_text()
        self.assertEqual(runner_text.splitlines()[0], canonical_header)
        self.assertIn("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n", runner_text)
        self.assertNotIn("SupplementaryGroups=jellyfin", runner_text)

        cmds = self.commands.read_text().splitlines()
        reload_idx = cmds.index("systemctl daemon-reload")
        reset_idx = cmds.index("systemctl reset-failed af-transcode-worker.service")
        restart_idx = cmds.index("systemctl restart af-transcode-worker.service")
        self.assertLess(reload_idx, reset_idx)
        self.assertLess(reset_idx, restart_idx)

    def test_deploy_reconciles_legacy_header_transcode_files_to_canonical_header(self):
        self.prepare_live_units()
        canonical_header, legacy_header = _parse_rust_peer_managed_headers()
        shim_path = self.root / "usr" / "lib" / "aetherflow" / "transcode" / "ffmpeg"
        shim_path.parent.mkdir(parents=True, exist_ok=True)
        shim_path.write_bytes(b"old-shim-bin")
        shim_path.chmod(0o755)

        tmpfiles_dir = self.env_dir.parent / "tmpfiles.d"
        tmpfiles_dir.mkdir(parents=True, exist_ok=True)
        dispatcher_tf = tmpfiles_dir / "aetherflow-transcode.conf"
        # Body already matches target; legacy header must still be normalized to canonical.
        dispatcher_tf.write_text(
            f"{legacy_header}\nd /run/aetherflow-transcode 0750 aetherflow af-transcode -\n"
        )

        worker_unit = self.units / "af-transcode-worker.service"
        worker_unit.write_text(
            f"{legacy_header}\n[Service]\nUser=af-transcode\nGroup=af-transcode\n"
            f"ExecStart=/opt/AetherFlow/releases/old/bin/af-transcode worker\n"
        )

        api_dir = self.units / "aetherflow-api.service.d"
        api_dir.mkdir(parents=True, exist_ok=True)
        api_conf = api_dir / "20-aetherflow-transcode.conf"
        api_conf.write_text(
            f"{legacy_header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
            f"SupplementaryGroups=jellyfin\n"
        )

        # Runner drop-in whose body already matches target; must still rewrite header.
        runner_dir = self.units / "aetherflow-runner.service.d"
        runner_dir.mkdir(parents=True, exist_ok=True)
        runner_conf = runner_dir / "20-aetherflow-transcode.conf"
        runner_conf.write_text(
            f"{legacy_header}\n[Service]\nEnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n"
        )

        jf_dir = self.units / "jellyfin.service.d"
        jf_dir.mkdir(parents=True, exist_ok=True)
        jf_conf = jf_dir / "20-aetherflow-transcode.conf"
        jf_conf.write_text(
            f"{legacy_header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
        )
        # A legacy-header .env that already exists must be recognised and rewritten too.
        jf_env = jf_dir / "20-aetherflow-transcode.env"
        jf_env.write_text(f"{legacy_header}\nJELLYFIN_FFMPEG_OPT=--ffmpeg=/usr/lib/jellyfin-ffmpeg/ffmpeg\n")

        res = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertNotIn("is unmanaged", res.stdout + res.stderr)

        for managed_file in (dispatcher_tf, worker_unit, api_conf, runner_conf, jf_conf, jf_env):
            self.assertTrue(managed_file.is_file(), f"expected {managed_file} to exist")
            content = managed_file.read_text()
            self.assertEqual(
                content.splitlines()[0],
                canonical_header,
                f"{managed_file.name} did not normalize to canonical header",
            )
            self.assertNotIn(legacy_header, content)

        self.assertIn(f"ExecStart={self.current}/bin/af-transcode worker\n", worker_unit.read_text())
        self.assertIn("SupplementaryGroups=af-transcode\n", api_conf.read_text())
        self.assertIn(f"JELLYFIN_FFMPEG_OPT=--ffmpeg={shim_path}\n", jf_env.read_text())

    def test_deploy_leaves_unmanaged_transcode_files_untouched(self):
        self.prepare_live_units()
        canonical_header, _ = _parse_rust_peer_managed_headers()
        shim_path = self.root / "usr" / "lib" / "aetherflow" / "transcode" / "ffmpeg"
        shim_path.parent.mkdir(parents=True, exist_ok=True)
        shim_path.write_bytes(b"old-shim-bin")
        shim_path.chmod(0o755)

        worker_unit = self.units / "af-transcode-worker.service"
        worker_unit.write_text(
            "[Service]\nUser=jellyfin\nExecStart=/opt/custom/af-transcode worker\n"
        )
        api_dir = self.units / "aetherflow-api.service.d"
        api_dir.mkdir(parents=True, exist_ok=True)
        api_conf = api_dir / "20-aetherflow-transcode.conf"
        api_conf.write_text("[Service]\nSupplementaryGroups=jellyfin\n")
        # The whole first line must be the header (as in Rust); an annotated header is operator-owned.
        jf_dir = self.units / "jellyfin.service.d"
        jf_dir.mkdir(parents=True, exist_ok=True)
        jf_conf = jf_dir / "20-aetherflow-transcode.conf"
        jf_conf.write_text(
            f"{canonical_header} (edited by hand)\n[Service]\nEnvironment=JELLYFIN_FFMPEG=/opt/ffmpeg\n"
        )
        jf_env = jf_dir / "20-aetherflow-transcode.env"
        originals = {path: path.read_bytes() for path in (worker_unit, api_conf, jf_conf)}

        res = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        for path, original in originals.items():
            self.assertEqual(path.read_bytes(), original, f"{path.name} must not be rewritten")
        self.assertFalse(jf_env.exists())

    def test_deploy_skips_restart_when_transcode_worker_inactive_and_disabled(self):
        self.prepare_live_units()
        res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_TRANSCODE_WORKER_ACTIVE="0",
            TEST_TRANSCODE_WORKER_ENABLED="0",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cmds = self.commands.read_text().splitlines()
        self.assertIn("systemctl is-active --quiet af-transcode-worker.service", cmds)
        self.assertIn("systemctl is-enabled af-transcode-worker.service", cmds)
        self.assertNotIn("systemctl reset-failed af-transcode-worker.service", cmds)
        self.assertNotIn("systemctl restart af-transcode-worker.service", cmds)

    def test_deploy_does_not_start_static_transcode_worker(self):
        # is-enabled exits 0 for a static unit, but nobody enabled it, so it must stay stopped.
        # af-release covers alias, indirect, generated and transient the same way.
        self.prepare_live_units()
        res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_TRANSCODE_WORKER_ACTIVE="0",
            TEST_TRANSCODE_WORKER_ENABLED_STATE="static",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cmds = self.commands.read_text().splitlines()
        self.assertIn("systemctl is-enabled af-transcode-worker.service", cmds)
        self.assertNotIn("systemctl reset-failed af-transcode-worker.service", cmds)
        self.assertNotIn("systemctl restart af-transcode-worker.service", cmds)

    def test_deploy_warns_and_succeeds_when_inactive_enabled_worker_restart_fails(self):
        self.prepare_live_units()
        res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_TRANSCODE_WORKER_ACTIVE="0",
            TEST_TRANSCODE_WORKER_ENABLED="1",
            TEST_FAIL_WORKER_RESTART="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cmds = self.commands.read_text().splitlines()
        self.assertIn("systemctl reset-failed af-transcode-worker.service", cmds)
        self.assertIn("systemctl restart af-transcode-worker.service", cmds)
        combined = res.stdout + res.stderr
        self.assertIn("WARN", combined)
        self.assertIn("af-transcode-worker.service", combined)

    def test_deploy_restarts_active_transcode_worker_strictly(self):
        self.prepare_live_units()
        res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_TRANSCODE_WORKER_ACTIVE="1",
            TEST_TRANSCODE_WORKER_ENABLED="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cmds = self.commands.read_text().splitlines()
        self.assertIn("systemctl is-active --quiet af-transcode-worker.service", cmds)
        self.assertIn("systemctl restart af-transcode-worker.service", cmds)
        self.assertNotIn("systemctl is-enabled af-transcode-worker.service", cmds)
        self.assertNotIn("systemctl reset-failed af-transcode-worker.service", cmds)

    def test_deploy_fails_when_active_transcode_worker_restart_fails(self):
        self.prepare_live_units()
        res = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_TRANSCODE_WORKER_ACTIVE="1",
            TEST_TRANSCODE_WORKER_ENABLED="1",
            TEST_FAIL_WORKER_RESTART="1",
        )
        self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
        cmds = self.commands.read_text().splitlines()
        self.assertIn("systemctl restart af-transcode-worker.service", cmds)
        self.assertNotIn("systemctl reset-failed af-transcode-worker.service", cmds)


    def test_pipe02_refuses_symlinked_helper_or_package_directories_before_swap(self):
        self.prepare_live_units()
        outside_pkg_dir = self.root / "outside-packages-victim"
        outside_pkg_dir.mkdir(parents=True)
        (outside_pkg_dir / "keep.txt").write_text("UNTOUCHED\n")
        (self.legacy_root / "packages").symlink_to(outside_pkg_dir)

        pkg_sym_res = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(pkg_sym_res.returncode, 4, pkg_sym_res.stdout + pkg_sym_res.stderr)
        self.assertFalse(self.current.exists())
        self.assertEqual((outside_pkg_dir / "keep.txt").read_text(), "UNTOUCHED\n")
        self.assertFalse((outside_pkg_dir / "common.sh").exists())

        (self.legacy_root / "packages").unlink()
        (self.releases / ".recovery_state.json").unlink(missing_ok=True)
        for cand in list(self.releases.iterdir()):
            if cand.is_dir() and not cand.name.startswith("."):
                shutil.rmtree(cand)

        outside_usr_bin = self.root / "outside-usr-bin-victim"
        outside_usr_bin.mkdir(parents=True)
        (self.root / "usr").mkdir(parents=True, exist_ok=True)
        (self.root / "usr" / "bin").symlink_to(outside_usr_bin)

        bin_sym_res = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(bin_sym_res.returncode, 4, bin_sym_res.stdout + bin_sym_res.stderr)
        self.assertFalse(self.current.exists())
        self.assertFalse((outside_usr_bin / "af-certbot-sync").exists())

    def _run_isolated_restart_systemd_units(self, af_script=None, *, symlink_af_target=None,
                                            non_symlink_current=False, in_rollback=False,
                                            current_link_override=None, conf_file=""):
        """Extracts and runs `restart_systemd_units` from deploy/release-manager.sh under an
        isolated EFFECTIVE_RELEASE_ROOT so Stage 3/4 handoff paths execute without requiring
        host `/etc/aetherflow-disposable-guest`."""
        script_src = Path(SCRIPT).read_text(encoding="utf-8")

        def extract_fn(name):
            lines = script_src.splitlines(keepends=True)
            start = next(i for i, line in enumerate(lines) if line.startswith(f"{name}() {{"))
            out = []
            for line in lines[start:]:
                out.append(line)
                if line == "}\n":
                    return "".join(out)
            raise AssertionError(f"Unclosed shell function {name}")

        rel_dir = self.releases / "1700000123"
        (rel_dir / "bin").mkdir(parents=True, exist_ok=True)
        if self.current.is_symlink() or self.current.exists():
            if self.current.is_symlink() or self.current.is_file():
                self.current.unlink()
            else:
                shutil.rmtree(self.current)
        if non_symlink_current:
            self.current.mkdir(parents=True, exist_ok=True)
            (self.current / "bin").mkdir(parents=True, exist_ok=True)
            af_path = self.current / "bin" / "af"
        else:
            self.current.symlink_to(rel_dir)
            af_path = rel_dir / "bin" / "af"

        if symlink_af_target is not None:
            if af_path.is_symlink() or af_path.exists():
                af_path.unlink()
            af_path.symlink_to(symlink_af_target)
        elif af_script is not None:
            if af_path.is_symlink():
                af_path.unlink()
            af_path.write_bytes(af_script)
            af_path.chmod(0o755)

        body = ""
        for helper in (
            "install_packaged_unit",
            "is_managed_transcode_file",
            "logical_transcode_path",
            "escape_systemd_specifiers_sh",
            "atomic_write_transcode_file_if_changed",
            "parse_worker_exec_binary_sh",
            "transcode_pid_is_ffmpeg_sh",
            "transcode_unit_has_active_ffmpeg_sh",
            "restart_enabled_transcode_apps_if_idle",
            "reconcile_peer_transcode_state",
            "restart_systemd_units",
        ):
            body += extract_fn(helper) + "\n"

        env_dir_iso = self.root / "etc" / "aetherflow"
        env_dir_iso.mkdir(parents=True, exist_ok=True)
        log_file = self.root / "deploy.log"
        current_link_val = current_link_override if current_link_override is not None else str(self.current)
        preamble = textwrap.dedent(
            f"""\
            set -euo pipefail
            CURRENT_LINK={current_link_val!r}
            RELEASES_DIR={str(self.releases)!r}
            EFFECTIVE_RELEASE_ROOT={str(self.root)!r}
            CONF_FILE={conf_file!r}
            REPO_DIR={str(self.root / "repo")!r}
            LEGACY_OPT_ROOT={str(self.legacy_root)!r}
            DRY_RUN_ROOT={str(self.dry)!r}
            LOG_FILE={str(log_file)!r}
            DATA_DIR={str(self.data)!r}
            ENV_DIR={str(env_dir_iso)!r}
            ENV_FILE={str(env_dir_iso / "aetherflow.env")!r}
            SQLITE_DB="aetherflow.sqlite"
            SYSTEMD_UNITS_SRC={str(rel_dir / "deploy" / "systemd")!r}
            SYSTEMD_UNITS_DST={str(self.units)!r}
            CLI_BIN_DIR={str(self.root / "usr" / "local" / "bin")!r}
            TRANSCODE_SHIM_PATH={str(self.root / "usr" / "lib" / "aetherflow" / "transcode" / "ffmpeg")!r}
            TRANSCODE_DISPATCHER_RUNTIME_DIR={str(self.root / "run" / "aetherflow-transcode")!r}
            AF_PEER_MANAGED_HEADER="# Managed by AetherFlow Peer Clustering. Do not edit manually."
            AF_LEGACY_PEER_TRANSCODE_MANAGED_HEADER="# Managed by AetherFlow Peer Storage — DO NOT EDIT MANUALLY"
            _AF_IN_ROLLBACK={1 if in_rollback else 0}
            verify_isolated_systemd_lifecycle_authorized() {{ :; }}
            log_info() {{ printf 'INFO %s\\n' "$*" | tee -a "${{LOG_FILE}}"; }}
            log_warn() {{ printf 'WARN %s\\n' "$*" | tee -a "${{LOG_FILE}}" >&2; }}
            log_error() {{ printf 'ERROR %s\\n' "$*" | tee -a "${{LOG_FILE}}" >&2; }}
            systemctl() {{
                printf 'systemctl %s\\n' "$*" >> {str(self.commands)!r}
                case "$1" in
                    is-active) return 1 ;;
                    is-enabled) printf 'disabled\\n'; return 1 ;;
                    *) return 0 ;;
                esac
            }}
            pm2() {{ return 0; }}
            """
        )
        return subprocess.run(
            ["bash", "-c", preamble + body + "\nrestart_systemd_units\n"],
            capture_output=True,
            text=True,
            timeout=30,
            env={
                "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                "TEST_ROOT": str(self.root),
            },
        )

    def test_deploy_stage3_hands_off_peer_transcode_reconcile_to_target_release_af_binary(self):
        self.prepare_live_units()
        marker = self.root / "handoff-ran.json"
        af_script = textwrap.dedent(
            f"""\
            #!/usr/bin/python3
            import json, os, sys
            cur_target = os.readlink(os.environ["CURRENT_LINK"])
            with open({str(self.commands)!r}, "a") as cmd_out:
                cmd_out.write("af-target " + " ".join(sys.argv[1:]) + "\\n")
            with open({str(marker)!r}, "w") as out:
                json.dump(
                    {{
                        "argv": sys.argv[1:],
                        "self": sys.argv[0],
                        "current_target": cur_target,
                        "handoff_env": os.environ.get("AETHERFLOW_STAGE3_RECONCILE_HANDOFF"),
                        "has_test_root": "TEST_ROOT" in os.environ,
                    }},
                    out,
                )
            print(json.dumps({{
                "status": "ok",
                "domain": "release",
                "action": "reconcile-transcode",
                "exit_code": 0,
                "message": "Reconciled peer transcode state",
                "data": {{
                    "shim_dirs_changed": False,
                    "transcode_env_migrated": False,
                    "transcode_env_mode_fixed": False,
                    "dispatcher_runtime_dir_fixed": False,
                    "tmpfiles_changed": False,
                    "jellyfin_dropin_present": True,
                    "jellyfin_dropin_changed": True,
                    "enabled_apps": ["jellyfin"],
                    "changed_apps": ["jellyfin"],
                    "apps_needing_idle_restart": ["jellyfin", "jellyfin"],
                    "worker_unit_changed": False,
                    "api_dropin_changed": False,
                    "runner_dropin_changed": False,
                }},
            }}))
            """
        ).encode("utf-8")

        res = self._run_isolated_restart_systemd_units(
            af_script=af_script, conf_file="deploy/release-manager.conf"
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue(marker.is_file(), "target release bin/af must execute during Stage 3")
        import json
        recorded = json.loads(marker.read_text())
        self.assertEqual(recorded["handoff_env"], "1")
        self.assertFalse(recorded["has_test_root"], "production child env must not pass TEST_ROOT")
        self.assertIn("--root", recorded["argv"])
        self.assertIn(str(self.root), recorded["argv"])
        self.assertIn("reconcile-transcode", recorded["argv"])
        self.assertNotIn("--config", recorded["argv"], "Stage 3 handoff must not forward --config")
        self.assertTrue(recorded["self"].startswith(recorded["current_target"] + "/"))
        cmds = self.commands.read_text().splitlines()
        handoff_idx = next(i for i, line in enumerate(cmds) if line.startswith("af-target "))
        reload_idx = cmds.index("systemctl daemon-reload")
        self.assertLess(handoff_idx, reload_idx, "target reconciler must run before daemon-reload")
        self.assertIn("Delegated post-swap peer transcode reconciliation", res.stdout + res.stderr)

    def test_deploy_stage3_skips_handoff_when_non_isolated_custom_transcode_overrides_active(self):
        self.prepare_live_units()
        header, _ = _parse_rust_peer_managed_headers()
        legacy_env = self.env_dir / "transcode.env"
        legacy_env.write_text("AF_TRANSCODE_WORKER_MAX_JOBS=6\n")
        jf_dir = self.units / "jellyfin.service.d"
        jf_dir.mkdir(parents=True, exist_ok=True)
        (jf_dir / "20-aetherflow-transcode.conf").write_text(
            f"{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
        )
        marker = self.root / "must-not-run-af"
        af_script = textwrap.dedent(
            f"""\
            #!/usr/bin/python3
            with open({str(marker)!r}, "w") as out:
                out.write("ran")
            """
        ).encode("utf-8")
        self.write_artifact(af_binary=af_script)

        # Without --root, base_env() sets custom ENV_DIR and TRANSCODE_SHIM_PATH;
        # bash must fall back instead of invoking `af` against real host paths.
        res = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse(marker.exists(), "non-isolated custom path overrides must skip af handoff")
        new_env = self.env_dir.parent / "aetherflow-transcode" / "transcode.env"
        self.assertEqual(new_env.read_text(), "AF_TRANSCODE_WORKER_MAX_JOBS=6\n")
        self.assertTrue((jf_dir / "20-aetherflow-transcode.env").is_file())
        self.assertIn("Custom transcode/env path overrides are active", res.stdout + res.stderr)

    def test_deploy_stage3_falls_back_to_bash_reconcile_when_target_af_unsupported(self):
        self.prepare_live_units()
        header, _ = _parse_rust_peer_managed_headers()
        iso_env_dir = self.root / "etc" / "aetherflow"
        iso_env_dir.mkdir(parents=True, exist_ok=True)
        legacy_env = iso_env_dir / "transcode.env"
        legacy_env.write_text("AF_TRANSCODE_WORKER_MAX_JOBS=5\n")
        jf_dir = self.units / "jellyfin.service.d"
        jf_dir.mkdir(parents=True, exist_ok=True)
        jf_conf = jf_dir / "20-aetherflow-transcode.conf"
        jf_conf.write_text(
            f"{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"
        )

        older_af = textwrap.dedent(
            """\
            #!/usr/bin/python3
            import json, sys
            sys.stderr.write(json.dumps({
                "status": "error",
                "domain": "cli",
                "action": "parse",
                "exit_code": 2,
                "error_kind": "usage_or_validation_error",
                "message": 'usage error: unknown release subcommand "reconcile-transcode" (expected: status, deploy, rollback, cleanup, migrate-systemd)',
            }) + "\\n")
            sys.exit(2)
            """
        ).encode("utf-8")

        res = self._run_isolated_restart_systemd_units(af_script=older_af)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        new_env = self.root / "etc" / "aetherflow-transcode" / "transcode.env"
        self.assertEqual(new_env.read_text(), "AF_TRANSCODE_WORKER_MAX_JOBS=5\n")
        self.assertEqual(legacy_env.read_text(), "AF_TRANSCODE_WORKER_MAX_JOBS=5\n")
        self.assertTrue((jf_dir / "20-aetherflow-transcode.env").is_file())
        self.assertIn("falling back to bash peer transcode reconciliation", res.stdout + res.stderr)

    def test_deploy_stage3_handoff_fails_closed_and_rollback_falls_back_safely(self):
        self.prepare_live_units()
        log_file = self.root / "deploy.log"

        # 1. Symlinked target bin/af must fail closed on Stage 3 without executing.
        outside_af = self.root / "outside-af"
        symlink_marker = self.root / "symlink-must-not-run"
        outside_af.write_text(f"#!/bin/sh\ntouch {str(symlink_marker)!r}\nexit 0\n")
        outside_af.chmod(0o755)
        res_sym = self._run_isolated_restart_systemd_units(symlink_af_target=outside_af)
        self.assertNotEqual(res_sym.returncode, 0, res_sym.stdout + res_sym.stderr)
        self.assertFalse(symlink_marker.exists(), "symlinked bin/af must never execute")
        self.assertIn("Refusing symlinked or non-regular target release CLI binary", log_file.read_text())

        # 2. Non-symlink CURRENT_LINK must fail closed on Stage 3.
        res_nonsym = self._run_isolated_restart_systemd_units(
            af_script=b"#!/bin/sh\nexit 0\n", non_symlink_current=True
        )
        self.assertNotEqual(res_nonsym.returncode, 0, res_nonsym.stdout + res_nonsym.stderr)
        self.assertIn("Refusing non-symlink current release link", log_file.read_text())

        # 3. Real domain="release" error must propagate and log ERROR.
        real_err_af = textwrap.dedent(
            """\
            #!/usr/bin/python3
            import json, sys
            sys.stderr.write(json.dumps({
                "status": "error",
                "domain": "release",
                "action": "reconcile-transcode",
                "exit_code": 2,
                "message": "refusing symlinked managed transcode drop-in",
            }) + "\\n")
            sys.exit(2)
            """
        ).encode("utf-8")
        res_real = self._run_isolated_restart_systemd_units(af_script=real_err_af)
        self.assertNotEqual(res_real.returncode, 0, res_real.stdout + res_real.stderr)
        self.assertIn("refusing symlinked managed transcode drop-in", log_file.read_text())

        # 4. Unknown option error on `reconcile-transcode` must fail closed (NOT unsupported fallback).
        opt_err_af = textwrap.dedent(
            """\
            #!/usr/bin/python3
            import json, sys
            sys.stderr.write(json.dumps({
                "status": "error",
                "domain": "cli",
                "action": "parse",
                "exit_code": 2,
                "message": "unknown option for 'af release reconcile-transcode': --bogus",
            }) + "\\n")
            sys.exit(2)
            """
        ).encode("utf-8")
        res_opt = self._run_isolated_restart_systemd_units(af_script=opt_err_af)
        self.assertNotEqual(res_opt.returncode, 0, res_opt.stdout + res_opt.stderr)
        self.assertIn("--bogus", log_file.read_text())

        # 5. Malformed non-list `enabled_apps` JSON must fail closed.
        bad_json_af = textwrap.dedent(
            """\
            #!/usr/bin/python3
            import json
            print(json.dumps({
                "status": "ok",
                "domain": "release",
                "action": "reconcile-transcode",
                "exit_code": 0,
                "message": "ok",
                "data": {"enabled_apps": "jellyfin"},
            }))
            """
        ).encode("utf-8")
        res_bad = self._run_isolated_restart_systemd_units(af_script=bad_json_af)
        self.assertNotEqual(res_bad.returncode, 0, res_bad.stdout + res_bad.stderr)
        self.assertIn("must be a JSON array of strings", log_file.read_text())

        # 6. On Stage 4 rollback (`_AF_IN_ROLLBACK=1`), symlinked bin/af is NEVER executed,
        # logs ERROR, and falls back to bash reconciliation so systemd restarts still complete.
        res_rb = self._run_isolated_restart_systemd_units(
            symlink_af_target=outside_af, in_rollback=True
        )
        self.assertEqual(res_rb.returncode, 0, res_rb.stdout + res_rb.stderr)
        self.assertFalse(symlink_marker.exists(), "rollback fallback must never execute untrusted symlink")
        self.assertIn("Rollback target release reconciler handoff failed", log_file.read_text())
        self.assertIn("systemctl restart aetherflow-api.service", self.commands.read_text())

        # 7. On Stage 4 rollback (`_AF_IN_ROLLBACK=1`), signal kill, non-JSON crash, and cli/parse
        # option errors fall back cleanly while real domain="release" errors still fail closed.
        res_rb_sig = self._run_isolated_restart_systemd_units(
            af_script=b"#!/bin/sh\nkill -KILL $$\n", in_rollback=True
        )
        self.assertEqual(res_rb_sig.returncode, 0, res_rb_sig.stdout + res_rb_sig.stderr)

        res_rb_crash = self._run_isolated_restart_systemd_units(
            af_script=b"#!/bin/sh\necho 'panic: crash' >&2\nexit 101\n", in_rollback=True
        )
        self.assertEqual(res_rb_crash.returncode, 0, res_rb_crash.stdout + res_rb_crash.stderr)

        res_rb_opt = self._run_isolated_restart_systemd_units(
            af_script=opt_err_af, in_rollback=True
        )
        self.assertEqual(res_rb_opt.returncode, 0, res_rb_opt.stdout + res_rb_opt.stderr)

        res_rb_real = self._run_isolated_restart_systemd_units(
            af_script=real_err_af, in_rollback=True
        )
        self.assertNotEqual(res_rb_real.returncode, 0, res_rb_real.stdout + res_rb_real.stderr)

        # 7b. `handoff_config_error` fails closed on forward Stage 3, but falls back cleanly on rollback.
        cfg_err_af = textwrap.dedent(
            """\
            #!/usr/bin/python3
            import json, sys
            sys.stderr.write(json.dumps({
                "status": "error",
                "domain": "release",
                "action": "reconcile-transcode",
                "exit_code": 2,
                "error_kind": "handoff_config_error",
                "message": "disallowed config key",
            }) + "\\n")
            sys.exit(2)
            """
        ).encode("utf-8")
        res_s3_cfg = self._run_isolated_restart_systemd_units(af_script=cfg_err_af)
        self.assertNotEqual(res_s3_cfg.returncode, 0, res_s3_cfg.stdout + res_s3_cfg.stderr)
        res_rb_cfg = self._run_isolated_restart_systemd_units(af_script=cfg_err_af, in_rollback=True)
        self.assertEqual(res_rb_cfg.returncode, 0, res_rb_cfg.stdout + res_rb_cfg.stderr)

        # 8. Non-boolean string `"false"` must not evaluate truthy as a restart trigger.
        str_bool_af = textwrap.dedent(
            """\
            #!/usr/bin/python3
            import json
            print(json.dumps({
                "status": "ok",
                "domain": "release",
                "action": "reconcile-transcode",
                "exit_code": 0,
                "message": "ok",
                "data": {
                    "transcode_env_migrated": "false",
                    "enabled_apps": ["jellyfin"],
                    "changed_apps": [],
                },
            }))
            """
        ).encode("utf-8")
        self.commands.write_text("")
        res_str_bool = self._run_isolated_restart_systemd_units(af_script=str_bool_af)
        self.assertEqual(res_str_bool.returncode, 0, res_str_bool.stdout + res_str_bool.stderr)
        self.assertNotIn("jellyfin.service", self.commands.read_text())

        # 9. Parent-traversal (`..`) through a symlinked ancestor in CURRENT_LINK must fail
        # closed on Stage 3 without executing the target binary.
        attacker_dir = self.root / "attacker-target"
        (attacker_dir / "nested").mkdir(parents=True, exist_ok=True)
        attacker_sym = self.root / "attacker-sym"
        attacker_sym.symlink_to(attacker_dir / "nested")
        traversal_marker = self.root / "traversal-must-not-run"
        traversal_af = textwrap.dedent(
            f"""\
            #!/usr/bin/python3
            with open({str(traversal_marker)!r}, "w") as out:
                out.write("ran")
            """
        ).encode("utf-8")
        traversal_current = f"{attacker_sym}/../current"
        res_trav = self._run_isolated_restart_systemd_units(
            af_script=traversal_af, current_link_override=traversal_current
        )
        self.assertNotEqual(res_trav.returncode, 0, res_trav.stdout + res_trav.stderr)
        self.assertFalse(traversal_marker.exists(), "CURRENT_LINK with '..' traversal must never execute target binary")
        self.assertIn("Refusing parent traversal in current release link", log_file.read_text())

    def test_cleanup_never_prunes_release_referenced_by_enabled_unit_execstart(self):
        for epoch in ("1700000100", "1700000200", "1700000300", "1700000400", "1700000500"):
            (self.releases / epoch / "bin").mkdir(parents=True)
        self.current.symlink_to(self.releases / "1700000500")
        (self.releases / ".previous_release").write_text(str(self.releases / "1700000400") + "\n")

        wants_dir = self.units / "multi-user.target.wants"
        wants_dir.mkdir(parents=True, exist_ok=True)
        worker_unit = self.units / "af-transcode-worker.service"
        worker_unit.write_text(
            "[Unit]\nDescription=Pinned Worker\n"
            "[Service]\nExecStart=/opt/AetherFlow/releases/1700000100/bin/af-transcode worker\n"
        )
        (wants_dir / "af-transcode-worker.service").symlink_to(worker_unit)

        dropin_unit = self.units / "custom-helper.service"
        dropin_unit.write_text("[Unit]\nDescription=Helper\n[Service]\nExecStart=/bin/true\n")
        dropin_dir = self.units / "custom-helper.service.d"
        dropin_dir.mkdir(parents=True, exist_ok=True)
        (dropin_dir / "override.conf").write_text(
            f"[Service]\nExecStart=\nExecStart=-{self.releases}/1700000200/bin/af-transcode worker\n"
        )
        (wants_dir / "custom-helper.service").symlink_to(dropin_unit)

        # Disabled unit referencing 1700000300 must not prevent pruning 1700000300.
        (self.units / "disabled-helper.service").write_text(
            "[Unit]\nDescription=Disabled\n"
            "[Service]\nExecStart=/opt/AetherFlow/releases/1700000300/bin/af-transcode worker\n"
        )

        res = self.run_manager("cleanup", MAX_RELEASES="3")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((self.releases / "1700000100").is_dir())
        self.assertTrue((self.releases / "1700000200").is_dir())
        self.assertFalse((self.releases / "1700000300").exists())
        combined = res.stdout + res.stderr
        self.assertIn("Skipping prune of release", combined)
        self.assertIn("af-transcode-worker.service", combined)
        self.assertIn("custom-helper.service", combined)

    def test_post_deploy_worker_socket_check_passes_fails_active_and_warns_enabled(self):
        self.prepare_live_units()
        sock_path = self.root / "w.sock"

        # 1. Active worker with a real listening Unix socket -> PASSES.
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            srv.bind(str(sock_path))
            srv.listen(1)
            res_ok = self.run_manager(
                "deploy",
                "--channel",
                "stable",
                TEST_TRANSCODE_WORKER_ACTIVE="1",
                TEST_TRANSCODE_WORKER_ENABLED="1",
                TRANSCODE_WORKER_SOCK=str(sock_path),
                TRANSCODE_WORKER_SOCK_WAIT_SECS="0",
            )
            self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
            self.assertIn("Post-deploy check PASSED", res_ok.stdout + res_ok.stderr)
        finally:
            srv.close()
            if sock_path.exists():
                sock_path.unlink()

        # 2. Active worker whose worker.sock is missing -> FAILS deploy (and rolls back).
        res_fail = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_TRANSCODE_WORKER_ACTIVE="1",
            TEST_TRANSCODE_WORKER_ENABLED="1",
            TRANSCODE_WORKER_SOCK=str(sock_path),
            TRANSCODE_WORKER_SOCK_WAIT_SECS="0",
        )
        self.assertNotEqual(res_fail.returncode, 0, res_fail.stdout + res_fail.stderr)
        self.assertIn("Post-deploy check FAILED", res_fail.stdout + res_fail.stderr)

        # 3. Inactive-but-enabled worker whose worker.sock is missing -> WARNS and succeeds.
        res_warn = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_TRANSCODE_WORKER_ACTIVE="0",
            TEST_TRANSCODE_WORKER_ENABLED="1",
            TRANSCODE_WORKER_SOCK=str(sock_path),
            TRANSCODE_WORKER_SOCK_WAIT_SECS="0",
        )
        self.assertEqual(res_warn.returncode, 0, res_warn.stdout + res_warn.stderr)
        self.assertIn("Post-deploy check WARNING", res_warn.stdout + res_warn.stderr)


if __name__ == "__main__":
    unittest.main()
