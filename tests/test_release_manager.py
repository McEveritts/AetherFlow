#!/usr/bin/env python3
import contextlib
import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import textwrap
import unittest


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "deploy" / "release-manager.sh"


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
    "install",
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
    ):
        binary = b"#!/bin/bash\necho aetherflow-api\n"
        unit = b"[Service]\nExecStart=/opt/AetherFlow/current/aetherflow-api\nFrom=artifact\n"
        runner = b"[Service]\nExecStart=/opt/AetherFlow/current/aetherflow-api runner\nFrom=artifact\n"
        entries = [
            ("aetherflow-api", binary, 0o755),
            (".version", version, 0o644),
            ("web/dist/index.html", index, 0o600),
            ("bin/af", b"cli-fixture", 0o600),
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
        return subprocess.run(
            [self.bash, str(SCRIPT), *args],
            env=self.base_env(**extra),
            text=True, capture_output=True, timeout=30,
        )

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

    def test_af_db_path_overrides_env_file(self):
        override = self.root / "live" / "override.sqlite"
        env_db = self.root / "live" / "from-env.sqlite"
        self.write_db(override, "override")
        self.write_db(env_db, "env")
        self.env_file.write_text(f"DB_PATH={env_db}\n")
        result = self.run_manager("deploy", "--dry-run", "--offline", AF_DB_PATH=str(override))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"Resolved database path: {override} (source: AF_DB_PATH)", result.stdout)
        self.assertEqual(self.marker(self.snapshot()), "override")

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

    def test_unit_aetherflow_db_path_when_db_path_missing(self):
        other_db = self.root / "live" / "from-aether.sqlite"
        self.write_db(other_db, "aether")
        self.env_file.write_text("\n")
        result = self.run_manager(
            "deploy", "--dry-run", "--offline",
            TEST_UNIT_ENV=f"Environment=AETHERFLOW_DB_PATH={other_db}",
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("source: systemd:aetherflow-api:AETHERFLOW_DB_PATH", result.stdout)
        self.assertEqual(self.marker(self.snapshot()), "aether")

    def test_data_dir_fallback_when_systemctl_absent(self):
        (self.mock / "systemctl").unlink()
        fhs_db = self.data / "aetherflow.sqlite"
        self.write_db(fhs_db, "fhs")
        self.env_file.write_text("# comment only\n")
        result = self.run_manager("deploy", "--dry-run", "--offline")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"Resolved database path: {fhs_db} (source: DATA_DIR)", result.stdout)
        self.assertEqual(self.marker(self.snapshot()), "fhs")
        self.assertNotIn("systemctl ", self.commands.read_text())

    def test_stage0_does_not_copy_legacy_db_when_live_path_is_elsewhere(self):
        live_db = self.root / "live" / "from-env.sqlite"
        legacy_db = self.legacy_root / "backend" / "data" / "aetherflow.sqlite"
        fhs_db = self.data / "aetherflow.sqlite"
        self.write_db(live_db, "env")
        self.write_db(legacy_db, "legacy")
        self.env_file.write_text(f"DB_PATH={live_db}\n")
        result = self.run_manager("deploy", "--dry-run", "--offline")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"Skipping legacy database copy into {fhs_db}", result.stdout)
        self.assertFalse(fhs_db.exists())
        self.assertEqual(self.marker(legacy_db), "legacy")
        self.assertEqual(self.marker(self.snapshot()), "env")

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

    def test_failed_live_copy_does_not_become_a_placeholder(self):
        live_db = self.root / "live" / "from-env.sqlite"
        self.write_db(live_db, "env")
        self.env_file.write_text(f"DB_PATH={live_db}\n")
        self.write_executable(
            self.mock / "sqlite3",
            "#!/usr/bin/python3\nimport sys\nsys.stderr.write('backup refused\\n')\nsys.exit(1)\n",
        )
        result = self.run_manager("deploy", "--dry-run", "--offline")
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Failed to copy live database", result.stdout)
        self.assertNotIn("Created placeholder database", result.stdout)
        self.assertNotIn("DRY-RUN SUCCESSFUL", result.stdout)
        self.assertFalse((self.dry / "current").exists())
        self.assertEqual(self.marker(live_db), "env")

    def test_offline_dry_run_simulates_artifact(self):
        missing = self.root / "live" / "missing.sqlite"
        self.env_file.write_text(f"DB_PATH={missing}\n")
        result = self.run_manager("deploy", "--dry-run", "--offline", TEST_FORBID_CURL="1")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Offline mode", result.stdout)
        self.assertFalse(missing.exists())
        versions = list((self.dry / "releases").glob("*/.version"))
        self.assertEqual(len(versions), 1)
        repo_version = (ROOT / ".version").read_text(encoding="utf-8").strip()
        if not repo_version.startswith("v"):
            repo_version = f"v{repo_version}"
        self.assertEqual(versions[0].read_text().strip(), f"{repo_version}-dryrun")
        self.assertNotIn("curl ", self.commands.read_text())
        self.assertTrue((self.dry / "current").is_symlink())
        self.assertFalse((self.dry / "current" / "af").exists())
        self.assertFalse((self.dry / "current" / "speedtest-backend").exists())
        self.assertFalse((self.dry / "current" / "af-transcode").exists())
        self.assertTrue((self.dry / "current" / "bin" / "af").is_file())
        self.assertTrue((self.dry / "current" / "bin" / "speedtest-backend").is_file())
        self.assertTrue((self.dry / "current" / "bin" / "af-transcode").is_file())
        self.assertEqual((self.dry / "current" / "bin" / "af-transcode").stat().st_mode & 0o777, 0o755)
        self.assertTrue((self.dry / "current" / "plugins" / "telemetry-inspector" / "plugin.manifest.json").is_file())
        placeholder_wasm = self.dry / "current" / "web" / "dist" / "dry-run-placeholder.wasm"
        self.assertTrue(placeholder_wasm.is_file())
        self.assertEqual(placeholder_wasm.stat().st_size, 0)
        self.assertFalse((self.dry / "current" / "web" / "dist" / "app.wasm").exists())
        self.assertTrue((self.dry / "usr" / "local" / "bin" / "af").is_symlink())
        for dry_helper in (
            self.dry / "opt" / "AetherFlow" / "packages" / "system" / "af-certbot-sync",
            self.dry / "usr" / "local" / "bin" / "AetherFlow" / "system" / "af-certbot-sync",
            self.dry / "usr" / "local" / "bin" / "af-certbot-sync",
            self.dry / "usr" / "bin" / "af-certbot-sync",
            self.dry / "usr" / "bin" / "af-systemd-sandbox",
        ):
            self.assertFalse(dry_helper.is_symlink(), f"expected regular file, not symlink: {dry_helper}")
            self.assertTrue(dry_helper.is_file(), f"missing dry-run synced helper: {dry_helper}")
            self.assertEqual(dry_helper.stat().st_mode & 0o777, 0o755)
        self.assertFalse((self.legacy_root / "packages").exists())
        self.assertFalse((self.root / "usr" / "local" / "bin" / "af-certbot-sync").exists())
        self.assertFalse((self.root / "usr" / "bin" / "af-certbot-sync").exists())

    def test_env_file_aetherflow_db_path_when_db_path_missing(self):
        other_db = self.root / "live" / "from-aether.sqlite"
        self.write_db(other_db, "aether")
        self.env_file.write_text(f"export AETHERFLOW_DB_PATH={other_db}\n")
        result = self.run_manager(
            "deploy", "--dry-run", "--offline",
            TEST_UNIT_ENV="Environment=DB_PATH=/should/not/win.sqlite",
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"source: env-file:{self.env_file}:AETHERFLOW_DB_PATH", result.stdout)
        self.assertEqual(self.marker(self.snapshot()), "aether")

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

    def test_accessible_release_is_checked_as_different_service_user(self):
        self.prepare_live_units()
        self.root.chmod(0o755)
        self.releases.chmod(0o755)
        result = self.run_manager("deploy", "--channel", "stable", TEST_SERVICE_USER="nobody")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(self.current.is_symlink())
        self.assertIn("service access verified", result.stdout)

    def test_stable_tag_falls_back_without_github_api(self):
        result = self.run_manager("deploy", "--dry-run", TEST_API_RATE_LIMITED="1")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("releases/download/v4.0.0/", self.commands.read_text())

    def test_stable_redirect_must_belong_to_expected_repository(self):
        result = self.run_manager("deploy", "--dry-run", TEST_API_RATE_LIMITED="1", TEST_LATEST_URL="https://example.com/releases/tag/v9.9.9")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("releases/download/", self.commands.read_text())

    def test_not_ready_rolls_back_without_replacing_units(self):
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
            TEST_HEALTH_BODY='{"uptime":"0.0s","database":"unreachable","redis":"disabled","status":"not_ready"}',
            TEST_ROLLBACK_HEALTH_CODE="200",
        )
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("ROLLBACK COMPLETE", result.stdout)
        self.assertEqual(self.current.resolve(), previous.resolve())
        self.assertEqual((self.units / "aetherflow-api.service").read_text(), "LIVE-UNIT\n")
        self.assertEqual(self.marker(live_db), "env")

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

    def test_rollback_verifies_snapshot_without_python311_digest_helper(self):
        database_path, snapshot_dir = self.prepare_rejected_snapshot_rollback()
        compatibility_dir = self.root / "python310-compatibility"
        compatibility_dir.mkdir()
        (compatibility_dir / "sitecustomize.py").write_text(
            'import hashlib\nif hasattr(hashlib, "file_digest"):\n    delattr(hashlib, "file_digest")\n'
        )
        environment = self.base_env(PYTHONPATH=str(compatibility_dir))
        capability = subprocess.run(
            [str(self.tools / "python3"), "-c", 'import hashlib; print(hasattr(hashlib, "file_digest"))'],
            env=environment, capture_output=True, text=True,
        )
        self.assertEqual(capability.returncode, 0, capability.stderr)
        self.assertEqual(capability.stdout.strip(), "False")
        manifest = snapshot_dir / "MANIFEST.sha256"
        valid_manifest = manifest.read_text()
        original_database = database_path.read_bytes()
        manifest.write_text("0" * 64 + "  aetherflow.sqlite.bak\n")
        rejected = self.run_manager("rollback", PYTHONPATH=str(compatibility_dir))
        self.assertEqual(rejected.returncode, 4, rejected.stdout + rejected.stderr)
        self.assertEqual(database_path.read_bytes(), original_database)
        self.assertNotIn("systemctl restart", self.commands.read_text())
        manifest.write_text(valid_manifest)
        self.commands.write_text("")
        recovered = self.run_manager("rollback", PYTHONPATH=str(compatibility_dir))
        self.assertEqual(recovered.returncode, 0, recovered.stdout + recovered.stderr)
        self.assertIn("ROLLBACK COMPLETE", recovered.stdout)
        self.assertEqual(self.marker(database_path), "verified golden fixture")
        self.assertFalse(Path(str(database_path) + "-wal").exists())
        self.assertFalse(Path(str(database_path) + "-shm").exists())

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

    def test_legacy_experimental_channel_redirects_to_nightly(self):
        live_db = self.root / "live" / "from-env.sqlite"
        self.write_db(live_db, "env")
        self.env_file.write_text(f"DB_PATH={live_db}\n")
        legacy_only_json = (
            '[{"tag_name":"experimental","draft":false,"prerelease":true,"target_commitish":"experimental"},'
            '{"tag_name":"v3.2.6","draft":false,"prerelease":false,"target_commitish":"master"}]'
        )
        rejected = self.run_manager(
            "deploy", "--channel", "experimental", "--dry-run",
            TEST_RELEASES_JSON=legacy_only_json,
        )
        self.assertNotEqual(rejected.returncode, 0, rejected.stdout + rejected.stderr)
        self.assertNotIn("releases/download/nightly/", self.commands.read_text())

        self.commands.write_text("")
        self.write_artifact(version=b"v4.0.0-nightly.123.1\n")
        releases_json = (
            '[{"tag_name":"experimental","draft":false,"prerelease":true,"target_commitish":"experimental"},'
            '{"tag_name":"v4.0.0-nightly.123.1","draft":false,"prerelease":true,"target_commitish":"nightly"},'
            '{"tag_name":"v3.2.6","draft":false,"prerelease":false,"target_commitish":"master"}]'
        )
        result = self.run_manager(
            "deploy", "--channel", "experimental", "--dry-run",
            TEST_RELEASES_JSON=releases_json,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Resolved release tag v4.0.0-nightly.123.1 for channel nightly.", result.stdout)
        self.assertIn("releases/download/v4.0.0-nightly.123.1/aetherflow-linux-amd64.tar.gz", self.commands.read_text())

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

    def test_isolated_root_rejects_out_of_root_db_and_skips_host_systemd_env(self):
        self.env_file.write_text("# no db override in env file\n")
        host_unit_res = self.run_manager(
            "deploy",
            "--root",
            str(self.root),
            "--dry-run",
            "--offline",
            TEST_UNIT_ENV="Environment=DB_PATH=/var/lib/aetherflow/host-prod.sqlite",
        )
        self.assertEqual(host_unit_res.returncode, 0, host_unit_res.stdout + host_unit_res.stderr)
        self.assertIn(
            f"Resolved database path: {self.data / 'aetherflow.sqlite'} (source: DATA_DIR)",
            host_unit_res.stdout,
        )

        self.env_file.write_text("DB_PATH=/var/lib/aetherflow/outside.sqlite\n")
        escape_res = self.run_manager(
            "deploy",
            "--root",
            str(self.root),
            "--dry-run",
            "--offline",
        )
        self.assertEqual(escape_res.returncode, 4, escape_res.stdout + escape_res.stderr)
        self.assertIn("escapes isolated release root", escape_res.stdout + escape_res.stderr)

    def test_log_json_escaping_and_staging_cleanup_ignore_dotfiles(self):
        import json

        (self.dry / "releases").mkdir(parents=True, exist_ok=True)
        staging_dir = self.dry / "releases" / ".staging.9999999.fixture"
        staging_dir.mkdir(parents=True, exist_ok=True)
        (staging_dir / "keep").write_text("active staging\n")
        for epoch in ("10", "20", "30", "40"):
            old_rel = self.dry / "releases" / epoch
            old_rel.mkdir(parents=True, exist_ok=True)
            (old_rel / "aetherflow-api").write_text("old")

        conf_path = self.root / 'quote"slash\\name.conf'
        conf_path.write_text('RELEASE_CHANNEL="nightly"\n')
        res = self.run_manager("cleanup", "--dry-run", "--config", str(conf_path))
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue(staging_dir.exists())
        self.assertFalse((self.dry / "releases" / "10").exists())
        self.assertTrue((self.dry / "releases" / "40").exists())
        log_file = self.dry / "deploy.log"
        for line in log_file.read_text().splitlines():
            if line.strip():
                json.loads(line)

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

    def test_explicit_rollback_runs_health_probe_and_fails_when_unhealthy(self):
        database_path, _ = self.prepare_rejected_snapshot_rollback()
        result = self.run_manager(
            "rollback",
            TEST_HEALTH_CODE="503",
            TEST_HEALTH_BODY='{"status":"not_ready","database":"unreachable"}',
        )
        self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
        self.assertIn("Health probe failed after rollback", result.stdout + result.stderr)
        self.assertEqual(self.marker(database_path), "verified golden fixture")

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

    def test_cleanup_prunes_stale_staging_directories_even_below_max_releases(self):
        stale_stage = self.releases / ".staging.1700000000.abcdef"
        stale_stage.mkdir(parents=True)
        (stale_stage / "partial").write_text("leftover\n")
        stale_native = self.releases / ".staging-1700000000-abcdef"
        stale_native.mkdir(parents=True)
        (stale_native / "partial").write_text("leftover\n")
        old_ts = 1700000000
        os.utime(stale_stage, (old_ts, old_ts))
        os.utime(stale_native, (old_ts, old_ts))

        fresh_stage = self.releases / ".staging.fresh.123456"
        fresh_stage.mkdir(parents=True)
        fresh_native = self.releases / ".staging-fresh-123456"
        fresh_native.mkdir(parents=True)

        result = self.run_manager("cleanup")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(stale_stage.exists())
        self.assertFalse(stale_native.exists())
        self.assertTrue(fresh_stage.exists())
        self.assertTrue(fresh_native.exists())

    def test_retention_error_does_not_fail_completed_deployment(self):
        import json

        releases = self.dry / "releases"
        removable, blocked = releases / "10", releases / "20"
        removable.mkdir(parents=True)
        blocked.mkdir()
        self.write_executable(self.mock / "rm", '''
            #!/bin/sh
            for argument do
                if [ "$argument" = "$TEST_BLOCKED_RELEASE" ]; then
                    exit 1
                fi
            done
            exec "$TEST_REAL_RM" "$@"
        ''')
        config = self.root / "retention.conf"
        config.write_text('MAX_RELEASES="1"\n')
        failure_fixture = {"TEST_BLOCKED_RELEASE": str(blocked), "TEST_REAL_RM": str(self.tools / "rm")}
        result = self.run_manager(
            "deploy", "--dry-run", "--offline", "--config", str(config),
            **failure_fixture,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(removable.exists())
        self.assertTrue(blocked.is_dir())
        recovery = json.loads((releases / ".recovery_state.json").read_text())
        self.assertEqual(recovery["phase"], "complete")
        self.assertEqual((self.dry / "current").resolve(), Path(recovery["candidate_release"]))
        self.assertIn("Release retention cleanup can be retried", result.stdout + result.stderr)

        cleanup = self.run_manager("cleanup", "--dry-run", "--config", str(config), **failure_fixture)
        self.assertNotEqual(cleanup.returncode, 0, cleanup.stdout + cleanup.stderr)
        self.assertEqual(json.loads((releases / ".recovery_state.json").read_text())["phase"], "failed")
        self.assertEqual((self.dry / "current").resolve(), Path(recovery["candidate_release"]))

    def test_stage0_migrates_legacy_v3_slot_current_backend_db_and_env(self):
        v3_slot = self.releases / "v3.2.5"
        (v3_slot / "backend" / "data").mkdir(parents=True)
        self.write_db(v3_slot / "backend" / "data" / "aetherflow.sqlite", "v3-slot-marker")
        (v3_slot / "backend" / ".env").write_text("JWT_SECRET=slot-secret-value\n")
        self.current.symlink_to(v3_slot)

        result = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.marker(self.data / "aetherflow.sqlite"), "v3-slot-marker")
        self.assertEqual(self.env_file.read_text(), "JWT_SECRET=slot-secret-value\n")

    def test_deploy_removes_conflicting_defaults_and_log_retention_dropins(self):
        # Include deploy/log-retention.py and log-retention units in artifact so retention drop-in path is exercised
        binary = b"#!/bin/bash\necho aetherflow-api\n"
        unit = (ROOT / "deploy/systemd/aetherflow-api.service").read_bytes()
        runner = (ROOT / "deploy/systemd/aetherflow-runner.service").read_bytes()
        ret_svc = (ROOT / "deploy/systemd/aetherflow-log-retention.service").read_bytes()
        ret_tmr = (ROOT / "deploy/systemd/aetherflow-log-retention.timer").read_bytes()
        ret_py = (ROOT / "deploy/log-retention.py").read_bytes()
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
            for name, payload, mode in (
                ("aetherflow-api", binary, 0o755),
                (".version", b"v4.0.0\n", 0o644),
                ("web/dist/index.html", b"<html>app</html>", 0o644),
                ("web/dist/app.wasm", b"wasm", 0o644),
                ("speedtest-backend", b"speedtest-fixture", 0o755),
                ("deploy/log-retention.py", ret_py, 0o755),
                ("deploy/systemd/aetherflow-api.service", unit, 0o644),
                ("deploy/systemd/aetherflow-runner.service", runner, 0o644),
                ("deploy/systemd/aetherflow-log-retention.service", ret_svc, 0o644),
                ("deploy/systemd/aetherflow-log-retention.timer", ret_tmr, 0o644),
            ):
                info = tarfile.TarInfo(name)
                info.size = len(payload)
                info.mode = mode
                archive.addfile(info, io.BytesIO(payload))
        data = buffer.getvalue()
        (self.root / "artifact.tar.gz").write_bytes(data)
        digest = hashlib.sha256(data).hexdigest()
        (self.root / "SHA256SUMS").write_text(digest + "  aetherflow-linux-amd64.tar.gz\n")

        # Seed stale conflicting drop-ins that previously overrode TimeoutStopSec=35s, RestartSec=5s, and UMask=0027
        for u in ("aetherflow-api.service", "aetherflow-runner.service", "aetherflow-log-retention.service"):
            ddir = self.units / f"{u}.d"
            ddir.mkdir(parents=True, exist_ok=True)
            (ddir / "05-aetherflow-unit-defaults.conf").write_text("[Service]\nRestartSec=3s\nTimeoutStopSec=30s\n")
        (self.units / "aetherflow-log-retention.service.d/10-aetherflow-hardening.conf").write_text(
            "[Service]\nUMask=0077\n"
        )
        (self.units / "aetherflow-runner.service.d/10-aetherflow-hardening.conf").write_text(
            "[Service]\nLogsDirectoryPreserve=yes\n"
        )

        result = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

        for u in ("aetherflow-api.service", "aetherflow-runner.service", "aetherflow-log-retention.service"):
            self.assertFalse(
                (self.units / f"{u}.d/05-aetherflow-unit-defaults.conf").exists(),
                f"Stale 05-aetherflow-unit-defaults.conf should be removed for {u}",
            )
        self.assertFalse(
            (self.units / "aetherflow-log-retention.service.d/10-aetherflow-hardening.conf").exists(),
            "Conflicting log-retention 10-aetherflow-hardening.conf (UMask=0077) should be removed",
        )
        api_hardening = (self.units / "aetherflow-api.service.d/10-aetherflow-hardening.conf").read_text()
        runner_hardening = (self.units / "aetherflow-runner.service.d/10-aetherflow-hardening.conf").read_text()
        self.assertIn("UMask=0027", api_hardening)
        self.assertIn("UMask=0077", runner_hardening)
        self.assertIn("LogsDirectory=aetherflow\n", runner_hardening)
        self.assertNotIn("LogsDirectoryPreserve=", runner_hardening)

    def test_legacy_bundle_without_af_transcode_remains_installable(self):
        live_db = self.root / "live" / "from-env.sqlite"
        self.write_db(live_db, "env")
        self.env_file.write_text(f"DB_PATH={live_db}\n")
        self.prepare_live_units()
        self.write_artifact(include_transcode=False)
        result = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Health probe PASSED", result.stdout)
        self.assertTrue(self.current.is_symlink())
        self.assertFalse((self.current / "bin" / "af-transcode").exists())
        self.assertFalse((self.current / "af-transcode").exists())
        self.assertEqual((self.current / "bin" / "af").stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.current / "bin" / "speedtest-backend").stat().st_mode & 0o777, 0o755)

    def test_package_automation_jellyfin_uses_transcode_socket_directory(self):
        import json

        automation = json.loads((ROOT / "config" / "package_automation.json").read_text(encoding="utf-8"))
        rw_paths = automation["jellyfin"]["sandbox_rw_paths"]
        self.assertIn("-/run/aetherflow-transcode", rw_paths)
        self.assertNotIn("-/run/aetherflow-transcode/transcode.sock", rw_paths)

    def test_deploy_refreshes_transcode_shim_atomically_and_stays_dormant_when_absent(self):
        self.prepare_live_units()
        shim_path = self.root / "usr" / "lib" / "aetherflow" / "transcode" / "ffmpeg"

        # 1. Absent shim stays dormant and never creates the transcode directory or shim file.
        dormant = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(dormant.returncode, 0, dormant.stdout + dormant.stderr)
        self.assertFalse(shim_path.exists())
        self.assertFalse(shim_path.parent.exists())

        # 2. Existing regular shim is atomically replaced via sibling temp + rename (new inode, 0755).
        shim_path.parent.mkdir(parents=True)
        shim_path.write_bytes(b"old-shim-v1")
        shim_path.chmod(0o755)
        old_ino = shim_path.lstat().st_ino
        with shim_path.open("rb") as old_handle:
            refreshed = self.run_manager("deploy", "--channel", "stable")
            self.assertEqual(refreshed.returncode, 0, refreshed.stdout + refreshed.stderr)
            self.assertEqual(old_handle.read(), b"old-shim-v1")
        new_stat = shim_path.lstat()
        self.assertNotEqual(new_stat.st_ino, old_ino)
        self.assertEqual(new_stat.st_mode & 0o777, 0o755)
        self.assertEqual(shim_path.read_bytes(), b"transcode-fixture")
        self.assertEqual([p.name for p in shim_path.parent.iterdir()], ["ffmpeg"])

        # 3. Legacy release without bin/af-transcode leaves an existing shim untouched.
        self.write_artifact(include_transcode=False)
        legacy = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(legacy.returncode, 0, legacy.stdout + legacy.stderr)
        self.assertEqual(shim_path.read_bytes(), b"transcode-fixture")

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

    def test_deploy_restarts_af_transcode_worker_only_when_active(self):
        self.prepare_live_units()

        # 1. Inactive worker: probes is-active and does NOT restart af-transcode-worker.service.
        inactive = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(inactive.returncode, 0, inactive.stdout + inactive.stderr)
        inactive_cmds = self.commands.read_text()
        self.assertIn("systemctl restart aetherflow-runner.service", inactive_cmds)
        self.assertIn("systemctl restart aetherflow-api.service", inactive_cmds)
        self.assertIn("systemctl is-active --quiet af-transcode-worker.service", inactive_cmds)
        self.assertNotIn("systemctl restart af-transcode-worker.service", inactive_cmds)

        # 2. Active worker: restarts af-transcode-worker.service strictly after aetherflow-api.service.
        self.commands.write_text("")
        active = self.run_manager("deploy", "--channel", "stable", TEST_TRANSCODE_WORKER_ACTIVE="1")
        self.assertEqual(active.returncode, 0, active.stdout + active.stderr)
        active_cmds = self.commands.read_text()
        self.assertIn("systemctl is-active --quiet af-transcode-worker.service", active_cmds)
        self.assertIn("systemctl restart af-transcode-worker.service", active_cmds)
        self.assertLess(
            active_cmds.index("systemctl restart aetherflow-api.service"),
            active_cmds.index("systemctl restart af-transcode-worker.service"),
        )

        # 3. Active worker restart failure fails health probe and triggers rollback (exit 2/4).
        self.commands.write_text("")
        failed = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_TRANSCODE_WORKER_ACTIVE="1",
            TEST_FAIL_WORKER_RESTART="1",
        )
        self.assertNotEqual(failed.returncode, 0, failed.stdout + failed.stderr)
        self.assertIn("systemctl restart af-transcode-worker.service", self.commands.read_text())

    def test_deploy_reconciles_legacy_transcode_state_and_stays_dormant_on_standalone(self):
        self.prepare_live_units()
        shim_path = self.root / "usr" / "lib" / "aetherflow" / "transcode" / "ffmpeg"
        new_env = self.root / "etc" / "aetherflow-transcode" / "transcode.env"

        # 1. Standalone host stays dormant and never creates etc/aetherflow-transcode.
        standalone = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(standalone.returncode, 0, standalone.stdout + standalone.stderr)
        self.assertFalse(new_env.exists())

        # 2. Legacy controller + worker setup is migrated without clobbering unmanaged files.
        header = "# Managed by AetherFlow Peer Storage — DO NOT EDIT MANUALLY"
        shim_path.parent.mkdir(parents=True)
        shim_path.write_bytes(b"old-shim")
        shim_path.chmod(0o755)
        (self.root / "usr" / "lib").chmod(0o750)
        shim_path.parent.parent.chmod(0o700)
        shim_path.parent.chmod(0o700)

        legacy_env = self.env_dir / "transcode.env"
        custom_env = "# Custom operator settings\nAF_TRANSCODE_WORKER_MAX_JOBS=10\n"
        legacy_env.write_text(custom_env)

        jf_dir = self.units / "jellyfin.service.d"
        jf_dir.mkdir(parents=True, exist_ok=True)
        jf_conf = jf_dir / "20-aetherflow-transcode.conf"
        jf_conf.write_text(
            f"{header}\n"
            "[Service]\n"
            "EnvironmentFile=-/etc/aetherflow/transcode.env\n"
            "Environment=JELLYFIN_FFMPEG=/usr/lib/aetherflow/transcode/ffmpeg\n"
            "Environment=TMPDIR=/var/cache/jellyfin/af-tmp\n"
        )

        worker_unit = self.units / "af-transcode-worker.service"
        worker_unit.write_text(
            f"{header}\n"
            "[Service]\n"
            "EnvironmentFile=-/etc/aetherflow/transcode.env\n"
            "ExecStart=/opt/AetherFlow/releases/old-epoch/bin/af-transcode worker\n"
        )
        api_conf = self.units / "aetherflow-api.service.d" / "20-aetherflow-transcode.conf"
        api_conf.parent.mkdir(parents=True, exist_ok=True)
        api_conf.write_text(f"{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n")
        runner_conf = self.units / "aetherflow-runner.service.d" / "20-aetherflow-transcode.conf"
        runner_conf.parent.mkdir(parents=True, exist_ok=True)
        runner_conf.write_text(f"{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n")

        # Put an unmanaged file that must be skipped.
        unmanaged_override = jf_dir / "99-operator.conf"
        unmanaged_override.write_text("[Service]\nEnvironment=OPERATOR=1\n")

        migrated = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(migrated.returncode, 0, migrated.stdout + migrated.stderr)

        self.assertEqual((self.root / "usr" / "lib").stat().st_mode & 0o777, 0o750)
        self.assertEqual(shim_path.parent.parent.stat().st_mode & 0o011, 0o011)
        self.assertEqual(shim_path.parent.stat().st_mode & 0o011, 0o011)

        self.assertEqual(new_env.read_text(), custom_env)
        self.assertEqual(legacy_env.read_text(), custom_env)
        self.assertEqual(new_env.stat().st_mode & 0o777, 0o640)

        jf_env = jf_dir / "20-aetherflow-transcode.env"
        self.assertTrue(jf_env.exists())
        self.assertIn(f"JELLYFIN_FFMPEG_OPT=--ffmpeg={shim_path}", jf_env.read_text())
        self.assertIn("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env", jf_conf.read_text())
        self.assertIn(f"EnvironmentFile=-{jf_env}", jf_conf.read_text())
        self.assertIn("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env", worker_unit.read_text())
        self.assertIn(f"ExecStart={self.current}/bin/af-transcode worker", worker_unit.read_text())
        self.assertIn("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env", api_conf.read_text())
        self.assertIn("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env", runner_conf.read_text())
        self.assertEqual(unmanaged_override.read_text(), "[Service]\nEnvironment=OPERATOR=1\n")

    def test_pipe15_archive_cap_512mib_and_dynamic_dry_run_version_fallback(self):
        self.prepare_live_units()
        res = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cmds = self.commands.read_text()
        self.assertIn("--max-filesize 536870912", cmds)
        self.assertNotIn("--max-filesize 268435456", cmds)
        self.assertIn("--max-filesize 4194304", cmds)

        standalone_root = self.root / "standalone-script-copy"
        standalone_deploy = standalone_root / "deploy"
        standalone_deploy.mkdir(parents=True)
        copied_script = standalone_deploy / "release-manager.sh"
        shutil.copy2(SCRIPT, copied_script)
        shutil.copy2(ROOT / "deploy" / "release-manager.conf", standalone_deploy / "release-manager.conf")

        for raw_ver, expected_stamp in (
            ("4.2.0\n", "v4.2.0-dryrun"),
            ("v4.3.1\n", "v4.3.1-dryrun"),
            (None, "v4.0.1-dryrun"),
        ):
            with self.subTest(raw_ver=raw_ver):
                ver_path = standalone_root / ".version"
                if raw_ver is None:
                    ver_path.unlink(missing_ok=True)
                else:
                    ver_path.write_text(raw_ver, encoding="utf-8")
                sub_dry = self.root / f"dry-ver-{expected_stamp}"
                sub_res = subprocess.run(
                    [self.bash, str(copied_script), "deploy", "--dry-run", "--offline"],
                    env=self.base_env(
                        DRY_RUN_ROOT=str(sub_dry),
                        REPO_DIR=str(self.root / "nonexistent-repo"),
                        TEST_FORBID_CURL="1",
                    ),
                    text=True,
                    capture_output=True,
                    timeout=30,
                )
                self.assertEqual(sub_res.returncode, 0, sub_res.stdout + sub_res.stderr)
                stamped = list((sub_dry / "releases").glob("*/.version"))
                self.assertEqual(len(stamped), 1)
                self.assertEqual(stamped[0].read_text(encoding="utf-8").strip(), expected_stamp)

    def test_pipe02_atomic_helper_and_package_sync_across_deploy_and_rollback(self):
        self.prepare_live_units()
        opt_pkgs = self.legacy_root / "packages"
        bin_pkgs = self.root / "usr" / "local" / "bin" / "AetherFlow"
        local_certbot = self.root / "usr" / "local" / "bin" / "af-certbot-sync"
        sys_certbot = self.root / "usr" / "bin" / "af-certbot-sync"
        sys_sandbox = self.root / "usr" / "bin" / "af-systemd-sandbox"

        # Seed stale package files, retired af-heal binaries, a pre-existing symlink at
        # /usr/local/bin/af-certbot-sync, and an open file descriptor on /usr/bin/af-certbot-sync.
        (opt_pkgs / "package" / "install").mkdir(parents=True)
        (opt_pkgs / "system").mkdir(parents=True)
        (opt_pkgs / "package" / "install" / "stale-pkg").write_text("stale-opt\n")
        (opt_pkgs / "system" / "af-heal").write_text("retired-opt-heal\n")

        (bin_pkgs / "lib").mkdir(parents=True)
        (bin_pkgs / "system").mkdir(parents=True)
        (bin_pkgs / "lib" / "stale-lib.sh").write_text("stale-bin-lib\n")
        (bin_pkgs / "system" / "af-heal").write_text("retired-bin-heal\n")

        local_certbot.parent.mkdir(parents=True, exist_ok=True)
        outside_victim = self.root / "certbot-symlink-victim"
        outside_victim.write_bytes(b"UNTOUCHED-VICTIM-PAYLOAD")
        local_certbot.symlink_to(outside_victim)

        sys_certbot.parent.mkdir(parents=True, exist_ok=True)
        sys_certbot.write_bytes(b"old-certbot-v0")
        sys_certbot.chmod(0o644)
        (sys_certbot.parent / "af-heal").write_text("retired-usr-bin-heal\n")
        old_sys_certbot_ino = sys_certbot.lstat().st_ino

        def assert_all_five_targets(tag_bytes: bytes) -> None:
            expected_files = (
                (opt_pkgs / "common.sh", b"#!/bin/bash\n# common " + tag_bytes + b"\n"),
                (opt_pkgs / "lib" / "cli_shim.sh", b"#!/bin/bash\n# cli_shim " + tag_bytes + b"\n"),
                (opt_pkgs / "package" / "install" / "installpackage-Nginx", b"#!/bin/bash\n# nginx " + tag_bytes + b"\n"),
                (opt_pkgs / "system" / "af", b"#!/bin/bash\n# legacy-af " + tag_bytes + b"\n"),
                (opt_pkgs / "system" / "af-certbot-sync", b"#!/bin/bash\n# certbot-sync " + tag_bytes + b"\n"),
                (opt_pkgs / "system" / "af-systemd-sandbox", b"#!/bin/bash\n# systemd-sandbox " + tag_bytes + b"\n"),
                (bin_pkgs / "common.sh", b"#!/bin/bash\n# common " + tag_bytes + b"\n"),
                (bin_pkgs / "lib" / "cli_shim.sh", b"#!/bin/bash\n# cli_shim " + tag_bytes + b"\n"),
                (bin_pkgs / "package" / "install" / "installpackage-Nginx", b"#!/bin/bash\n# nginx " + tag_bytes + b"\n"),
                (bin_pkgs / "system" / "af", b"#!/bin/bash\n# legacy-af " + tag_bytes + b"\n"),
                (bin_pkgs / "system" / "af-certbot-sync", b"#!/bin/bash\n# certbot-sync " + tag_bytes + b"\n"),
                (bin_pkgs / "system" / "af-systemd-sandbox", b"#!/bin/bash\n# systemd-sandbox " + tag_bytes + b"\n"),
                (local_certbot, b"#!/bin/bash\n# certbot-sync " + tag_bytes + b"\n"),
                (sys_certbot, b"#!/bin/bash\n# certbot-sync " + tag_bytes + b"\n"),
                (sys_sandbox, b"#!/bin/bash\n# systemd-sandbox " + tag_bytes + b"\n"),
            )
            for target_path, expected_payload in expected_files:
                self.assertFalse(target_path.is_symlink(), f"target must not be a symlink: {target_path}")
                self.assertTrue(target_path.is_file(), f"missing synced regular file: {target_path}")
                self.assertEqual(target_path.stat().st_mode & 0o777, 0o755, f"wrong mode on {target_path}")
                self.assertEqual(target_path.read_bytes(), expected_payload, f"wrong payload on {target_path}")
            for parent_dir in (opt_pkgs, bin_pkgs, local_certbot.parent, sys_certbot.parent):
                leftovers = list(parent_dir.rglob(".af-sync.*"))
                self.assertEqual(leftovers, [], f"leftover temp sync files in {parent_dir}: {leftovers}")

        # 1. Deploy v1: atomically syncs all 5 targets, replaces symlink without touching victim, prunes stale/af-heal.
        self.write_artifact(version=b"v4.0.0\n", packages_tag=b"v1")
        with sys_certbot.open("rb") as open_old_handle:
            deploy_v1 = self.run_manager("deploy", "--channel", "stable")
            self.assertEqual(deploy_v1.returncode, 0, deploy_v1.stdout + deploy_v1.stderr)
            self.assertEqual(open_old_handle.read(), b"old-certbot-v0")
        self.assertNotEqual(sys_certbot.lstat().st_ino, old_sys_certbot_ino)
        self.assertEqual(outside_victim.read_bytes(), b"UNTOUCHED-VICTIM-PAYLOAD")
        self.assertFalse((opt_pkgs / "package" / "install" / "stale-pkg").exists())
        self.assertFalse((bin_pkgs / "lib" / "stale-lib.sh").exists())
        self.assertFalse((opt_pkgs / "system" / "af-heal").exists())
        self.assertFalse((bin_pkgs / "system" / "af-heal").exists())
        self.assertFalse((sys_certbot.parent / "af-heal").exists())
        assert_all_five_targets(b"v1")

        # 2. Failed deploy of v2 auto-rolls back all 5 targets to v1.
        time_spacer = self.releases / "spacer"
        del time_spacer
        v1_release = self.current.resolve()
        # Rename v1 slot to 100 so epoch allocation for v2 never collides within the same second.
        slot_100 = self.releases / "100"
        v1_release.rename(slot_100)
        self.current.unlink()
        self.current.symlink_to(slot_100)

        self.write_artifact(version=b"v4.0.0\n", packages_tag=b"v2")
        failed_v2 = self.run_manager(
            "deploy",
            "--channel",
            "stable",
            TEST_HEALTH_CODE="503",
            TEST_HEALTH_BODY='{"status":"not_ready","database":"unreachable"}',
            TEST_ROLLBACK_HEALTH_CODE="200",
        )
        self.assertEqual(failed_v2.returncode, 2, failed_v2.stdout + failed_v2.stderr)
        self.assertEqual(self.current.resolve(), slot_100.resolve())
        assert_all_five_targets(b"v1")

        # 3. Healthy deploy of v2 updates all 5 targets to v2, then explicit rollback reverts all 5 targets to v1.
        for cand in list(self.releases.iterdir()):
            if cand.is_dir() and cand.name != "100":
                shutil.rmtree(cand)
        (self.releases / ".recovery_state.json").unlink(missing_ok=True)
        deploy_v2 = self.run_manager("deploy", "--channel", "stable")
        self.assertEqual(deploy_v2.returncode, 0, deploy_v2.stdout + deploy_v2.stderr)
        assert_all_five_targets(b"v2")

        explicit_rb = self.run_manager("rollback")
        self.assertEqual(explicit_rb.returncode, 0, explicit_rb.stdout + explicit_rb.stderr)
        self.assertEqual(self.current.resolve(), slot_100.resolve())
        assert_all_five_targets(b"v1")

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


class SourceReleaseFrontendTests(unittest.TestCase):
    def test_source_build_keeps_runtime_ui_after_cleanup(self):
        with tempfile.TemporaryDirectory(dir=RESOLVED_TMP_ROOT) as directory:
            root = Path(directory)
            repo = root / "repo"
            release = root / "release"
            for path in (
                repo / "scripts",
                repo / "frontend",
                repo / "backend-rs/crates/af-librespeed",
                repo / "backend-rs/crates/af-transcode",
                repo / "config",
                repo / "plugins/telemetry-inspector/backend/hooks",
                repo / "plugins/telemetry-inspector/frontend/dist",
                release,
            ):
                path.mkdir(parents=True)
            (repo / "frontend/source.ts").write_text("legacy source")
            (repo / "backend-rs/Cargo.lock").write_text("# lock\n")
            (repo / "backend-rs/crates/af-librespeed/Cargo.toml").touch()
            (repo / "backend-rs/crates/af-transcode/Cargo.toml").touch()
            (repo / "config/packages.json").write_text("[]\n")
            (repo / "plugins/telemetry-inspector/plugin.manifest.json").write_text('{"id":"telemetry-inspector"}\n')
            (repo / "plugins/telemetry-inspector/backend/hooks/start.sh").write_text("#!/usr/bin/env bash\nexit 0\n")
            (repo / "plugins/telemetry-inspector/backend/hooks/start.sh").chmod(0o644)
            (repo / "plugins/telemetry-inspector/backend/runtime.py").write_text("print('ok')\n")
            (repo / "plugins/telemetry-inspector/frontend/dist/index.html").write_text("<html>plugin</html>\n")
            (repo / "scripts/install_wasm_build_tools.sh").write_text("exit 0\n")
            (repo / "scripts/build_wasm_frontend.sh").write_text(
                'mkdir -p "$FRONTEND_DIST_DIR/locales"\n'
                'printf "<html>app</html>" > "$FRONTEND_DIST_DIR/index.html"\n'
                'printf wasm > "$FRONTEND_DIST_DIR/app.wasm"\n'
                'printf locale > "$FRONTEND_DIST_DIR/locales/en.json.gz"\n'
            )
            function = SCRIPT.read_text().split("build_from_source() {", 1)[1].split("\nsimulate_offline_artifact()", 1)[0]
            harness = '''set -euo pipefail
log_info() { :; }
log_error() { printf '%s\\n' "$*" >&2; }
log_fatal() { log_error "$*"; exit 1; }
git() { if [[ "$1" == rev-parse ]]; then printf abcdef0; fi; }
rsync() { cp -a "$REPO_DIR/." "$RELEASE_DIR/"; }
rustc() { printf 'rustc 1.99.1\\n'; }
cargo() {
  mkdir -p "$CARGO_TARGET_DIR/release"
  printf api > "$CARGO_TARGET_DIR/release/aetherflow-api"
  printf cli > "$CARGO_TARGET_DIR/release/af"
  case " $* " in
    *" --bin speedtest-backend "*) printf speedtest > "$CARGO_TARGET_DIR/release/speedtest-backend";;
  esac
  case " $* " in
    *" --bin af-transcode "*) printf transcode > "$CARGO_TARGET_DIR/release/af-transcode";;
  esac
}
''' + "build_from_source() {" + function + "\nbuild_from_source\n"
            env = {**os.environ, "REPO_DIR": str(repo), "RELEASE_DIR": str(release),
                   "LOG_FILE": str(root / "deploy.log"), "GIT_BRANCH": "master", "GIT_REMOTE": "origin",
                   "CHANNEL": "stable", "CARGO_TARGET_DIR": "custom-target"}
            result = subprocess.run(["bash", "-c", harness], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((release / "web/dist/index.html").read_text(), "<html>app</html>")
            self.assertEqual((release / "web/dist/app.wasm").read_text(), "wasm")
            self.assertEqual((release / "web/dist/locales/en.json.gz").read_text(), "locale")
            self.assertEqual((release / "bin/af").read_text(), "cli")
            self.assertFalse((release / "af").exists())
            self.assertEqual((release / "config/packages.json").read_text(), "[]\n")
            companion = release / "bin/speedtest-backend"
            self.assertEqual(companion.read_text(), "speedtest")
            self.assertEqual(companion.stat().st_mode & 0o777, 0o755)
            self.assertFalse((release / "speedtest-backend").exists())
            transcode = release / "bin/af-transcode"
            self.assertEqual(transcode.read_text(), "transcode")
            self.assertEqual(transcode.stat().st_mode & 0o777, 0o755)
            self.assertFalse((release / "af-transcode").exists())
            self.assertEqual(
                (release / "plugins/telemetry-inspector/plugin.manifest.json").read_text(),
                '{"id":"telemetry-inspector"}\n',
            )
            self.assertEqual(
                (release / "plugins/telemetry-inspector/backend/hooks/start.sh").stat().st_mode & 0o777,
                0o755,
            )
            self.assertFalse((release / "frontend").exists())
            self.assertTrue((repo / "frontend/source.ts").exists())


if __name__ == "__main__":
    unittest.main()
