"""Run Dispatcharr's generated ASGI wrapper and provisioning code without host changes."""
import asyncio
import contextlib
import json
import os
import shutil
from email.utils import formatdate
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import types
import unittest

import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions, replace_paths_once
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "packages/package/install/installpackage-dispatcharr"
SOURCE = INSTALLER.read_text(encoding="utf-8")
WRAPPER = SOURCE.split('cat > "${INSTALL_DIR}/aetherflow_asgi.py" <<\'EOF\'\n', 1)[1].split('\nEOF', 1)[0]


class FakeStreamingHttpResponse:
    """Mirrors the parts of Django's StreamingHttpResponse the wrapper relies on."""

    def __init__(self, content):
        try:
            self._iterator = iter(content)
            self.is_async = False
        except TypeError:
            self._iterator = aiter(content)
            self.is_async = True

    def make_bytes(self, value):
        return bytes(value)

    @property
    def streaming_content(self):
        if self.is_async:
            async def wrapper():
                async for part in self._iterator:
                    yield self.make_bytes(part)
            return wrapper()
        return map(self.make_bytes, self._iterator)


def fake_dispatcharr_modules(application, runtime_roles=frozenset({"uwsgi", "gunicorn"})):
    """Return (sys.modules overrides, response class, runtime module) for loading the wrapper."""
    upstream = types.ModuleType("dispatcharr.asgi")
    upstream.application = application
    response_class = type("StreamingHttpResponse", (FakeStreamingHttpResponse,), {})
    django_http = types.ModuleType("django.http")
    django_http.StreamingHttpResponse = response_class
    modules = {
        "dispatcharr": types.ModuleType("dispatcharr"), "dispatcharr.asgi": upstream,
        "django": types.ModuleType("django"), "django.http": django_http,
    }
    runtime = None
    if runtime_roles is not None:
        names = ("apps", "apps.proxy", "apps.proxy.live_proxy", "apps.proxy.live_proxy.runtime")
        packages = [types.ModuleType(name) for name in names]
        for parent, child in zip(packages, packages[1:]):
            setattr(parent, child.__name__.rsplit(".", 1)[1], child)
        runtime = packages[-1]
        runtime._RUNTIME_ROLES = runtime_roles
        modules.update(zip(names, packages))
    return modules, response_class, runtime


def load_wrapper(path, modules, environment=None):
    namespace = {"__file__": str(path)}
    with patch.dict(sys.modules, modules), patch.dict(os.environ, environment or {}):
        exec(compile(WRAPPER, namespace["__file__"], "exec"), namespace)
    return namespace


class DispatcharrStaticTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.install = self.root / "install"
        self.install.mkdir()
        self.forwarded = []

        async def django_application(scope, receive, send):
            self.forwarded.append(scope)
            await send({"type": "http.response.start", "status": 418, "headers": []})
            await send({"type": "http.response.body", "body": b"django"})

        modules, self.response_class, self.runtime = fake_dispatcharr_modules(django_application)
        self.wrapper = load_wrapper(self.install / "aetherflow_asgi.py", modules, {
            "DATA_DIR": str(self.root / "data"),
            "LOGOS_DIR": str(self.root / "custom-logos"),
        })
        self.wrapper["DATA_LOGO_DIR"] = self.root / "compat-data/logos"

    def file(self, relative, body):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body)
        return path

    def request(self, path, method="GET", scope_type="http"):
        messages = []

        async def receive():
            return {"type": "http.request"}

        async def send(message):
            messages.append(message)

        asyncio.run(self.wrapper["application"]({
            "type": scope_type, "method": method, "path": path,
        }, receive, send))
        return messages

    def assert_file(self, path, body, content_type, method="GET"):
        messages = self.request(path, method)
        self.assertEqual(messages[0]["status"], 200)
        headers = dict(messages[0]["headers"])
        self.assertEqual(headers[b"content-type"], content_type.encode())
        self.assertEqual(headers[b"content-length"], str(len(body)).encode())
        self.assertEqual(headers[b"x-content-type-options"], b"nosniff")
        self.assertEqual(b"".join(message["body"] for message in messages[1:]), body if method == "GET" else b"")
        self.assertFalse(messages[-1]["more_body"])
        self.assertEqual(self.forwarded, [])
        return messages


    def test_get_streams_large_files_and_head_only_sends_headers(self):
        body = b"x" * (65536 * 3 + 17)
        self.file("data/logos/large.png", body)
        messages = self.assert_file("/logos/large.png", body, "image/png")
        chunks = [message["body"] for message in messages[1:] if message["body"]]
        self.assertGreater(len(chunks), 1)
        self.assertLessEqual(max(map(len, chunks)), 65536)
        messages = self.assert_file("/logos/large.png", body, "image/png", "HEAD")
        self.assertEqual(len(messages), 2)


    def test_traversal_absolute_paths_and_symlinks_do_not_escape_roots(self):
        secret = self.file("secret", b"secret")
        sibling = self.file("install/static-other/private.js", b"private")
        assets = self.install / "static/assets"
        assets.mkdir(parents=True)
        (assets / "secret.js").symlink_to(secret)
        (self.install / "static/sibling.js").symlink_to(sibling)
        self.file("data/private.png", b"private logo")
        for path in (
            "/assets/../../../secret", "/assets/secret.js", "/static/sibling.js",
            "/static/../../secret", "/assets//" + str(secret),
            "/logos/../private.png", "/static/\x00invalid", "/assets/",
        ):
            with self.subTest(path=path):
                self.assertEqual(self.request(path)[0]["status"], 418)

    def test_asgi_paths_are_not_url_decoded_twice(self):
        self.file("install/static/assets/literal%20name.js", b"literal percent filename")
        self.assert_file("/assets/literal%20name.js", b"literal percent filename", "application/javascript")


class DispatcharrLiveStreamTests(unittest.TestCase):
    """Daphne must deliver Dispatcharr's endless sync TS generators chunk by chunk."""

    def setUp(self):
        async def django_application(scope, receive, send):
            raise AssertionError("not used")

        modules, self.response_class, self.runtime = fake_dispatcharr_modules(django_application)
        self.wrapper = load_wrapper(Path(tempfile.gettempdir()) / "aetherflow_asgi.py", modules)

    def test_endless_sync_generator_is_sent_incrementally_and_closed_on_disconnect(self):
        produced = []
        closed = threading.Event()

        def endless():
            try:
                while True:
                    produced.append(1)
                    yield b"chunk"
            finally:
                closed.set()

        async def client():
            body = self.response_class(endless()).__aiter__()
            parts = [await body.__anext__() for _ in range(3)]
            await body.aclose()  # Django's aclosing() on client disconnect
            return parts

        self.assertEqual(asyncio.run(client()), [b"chunk"] * 3)
        self.assertTrue(closed.wait(5), "generator cleanup (GeneratorExit) never ran")
        self.assertLess(len(produced), 10, "response body was drained instead of streamed")

    def test_disconnect_during_blocking_read_closes_generator_after_read_returns(self):
        reading, release, closed = threading.Event(), threading.Event(), threading.Event()

        def stream():
            try:
                yield b"first"
                reading.set()
                release.wait(5)
                yield b"second"
            finally:
                closed.set()

        async def client():
            body = self.response_class(stream()).__aiter__()
            first = await body.__anext__()
            blocked = asyncio.ensure_future(body.__anext__())
            await asyncio.to_thread(reading.wait, 5)
            blocked.cancel()  # Django cancels the response task on http.disconnect
            with contextlib.suppress(asyncio.CancelledError):
                await blocked
            await body.aclose()
            return first

        self.assertEqual(asyncio.run(client()), b"first")
        self.assertFalse(closed.is_set(), "closed a generator that was still executing")
        release.set()
        self.assertTrue(closed.wait(5))


    def test_generator_errors_propagate_to_the_handler(self):
        def broken():
            yield b"ok"
            raise RuntimeError("upstream failed")

        async def client():
            return [part async for part in self.response_class(broken())]

        with self.assertRaisesRegex(RuntimeError, "upstream failed"):
            asyncio.run(client())


UPGRADE_MOCK = r'''#!/usr/bin/python3
import os, pathlib, shutil, subprocess, sys
root = pathlib.Path(os.environ["TEST_ROOT"])
command, args = pathlib.Path(sys.argv[0]).name, sys.argv[1:]
failure = os.environ.get("FAIL_STAGE", "")
with (root / "commands").open("a") as log:
    log.write(command + " " + " ".join(args) + "\n")
if command == "git":
    if failure == "clone":
        sys.exit(1)
    sys.exit(subprocess.run(["/usr/bin/git", *args]).returncode)
elif command == "python3.13":
    if args[:2] == ["-m", "venv"]:
        if failure == "venv":
            sys.exit(1)
        venv = pathlib.Path(args[-1])
        (venv / "bin").mkdir(parents=True)
        for binary in ("python", "pip"):
            shutil.copyfile(__file__, venv / "bin" / binary)
            (venv / "bin" / binary).chmod(0o755)
        (venv / "bin/daphne").write_text("#!" + str(venv / "bin/python") + "\n")
elif command == "pip":
    if failure == "pip":
        sys.exit(1)
elif command == "python":
    if args[:2] == ["manage.py", "migrate"]:
        (root / "database").write_text("new-schema")
        if failure == "migrate":
            sys.exit(1)
    elif args[:2] == ["manage.py", "collectstatic"]:
        assert "--clear" in args
        if failure == "collectstatic":
            sys.exit(1)
        static = root / "opt/dispatcharr/static"
        static.mkdir()
        (static / "built").write_text("collected")
elif command == "npm":
    if failure == "npm" or failure == "build" and args == ["run", "build"]:
        sys.exit(1)
    if args and args[0] == "install":
        nm = pathlib.Path.cwd() / "node_modules/pkg"
        nm.mkdir(parents=True, exist_ok=True)
        (nm / "index.js").write_text("module.exports = 1;\n")
        cache = pathlib.Path.cwd() / ".cache"
        cache.mkdir(parents=True, exist_ok=True)
        (cache / "vite").write_text("cached")
    if args == ["run", "build"]:
        dist = pathlib.Path.cwd() / "dist"
        assert not dist.exists(), "stale frontend output survived"
        dist.mkdir()
        (dist / "app.js").write_text("new-bundle")
elif command == "runuser":
    if "pg_dump" in args:
        print((root / "database").read_text(), end="")
    elif "psql" in args and "-f" in args:
        source = args[args.index("-f") + 1]
        (root / "database").write_text(sys.stdin.read() if source == "-" else pathlib.Path(source).read_text())
elif command == "su":
    if args[:2] == ["-", "postgres"]:
        if "pg_dump" in args[-1]:
            print((root / "database").read_text(), end="")
        elif "pg_restore" in args[-1]:
            (root / "database").write_text(sys.stdin.read())
    else:
        sys.exit(subprocess.run(["bash", "-ec", args[-1]]).returncode)
elif command == "systemctl":
    units = [arg for arg in args[1:] if arg.endswith(".service")]
    if args[0] == "is-active":
        is_up = (root / ("active-" + units[0])).exists()
        if "--quiet" not in args:
            print("active" if is_up else "inactive")
        sys.exit(0 if is_up else 3)
    elif args[0] == "show":
        is_up = (root / ("active-" + units[0])).exists()
        print(f"LoadState=loaded\nActiveState={'active' if is_up else 'inactive'}\nMainPID={1234 if is_up else 0}\nUnitFileState={'enabled' if is_up else 'disabled'}")
        sys.exit(0)
    elif args[0] == "stop":
        for unit in units:
            (root / ("active-" + unit)).unlink(missing_ok=True)
    elif args[0] in ("start", "enable"):
        if failure == "systemctl" and args[0] == "enable" and "dispatcharr.service" in units:
            sys.exit(1)
        for unit in units:
            (root / ("active-" + unit)).touch()
elif command == "curl":
    if failure == "readiness":
        sys.exit(22)
    print('{"version":"0.33.0","timestamp":null}')
elif command == "sleep":
    pass
elif command not in ("apt-get", "chown", "id", "useradd"):
    raise RuntimeError((command, args))
'''


class DispatcharrUpgradeTests(unittest.TestCase):
    retained_environment = "CUSTOM_SETTING=old-env\n"

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.upstream = self.root / "upstream"
        self.upstream.mkdir()
        self.git(self.upstream, "init", "--initial-branch=main")
        for relative in ("pyproject.toml", "requirements.txt", "manage.py", "frontend/package.json", "frontend/dist/stale"):
            path = self.upstream / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("upstream-code")
        self.git(self.upstream, "add", ".")
        self.git(self.upstream, "commit", "-m", "new")
        self.git(self.upstream, "tag", "v0.33.0")
        self.target = self.git(self.upstream, "rev-parse", "HEAD").stdout.strip()
        commands = self.root / "bin"
        commands.mkdir()
        for name in ("git", "python3.13", "su", "runuser", "npm", "systemctl", "curl", "sleep", "apt-get", "chown", "id", "useradd"):
            binary = commands / name
            binary.write_text(UPGRADE_MOCK)
            binary.chmod(0o755)
        common = self.root / "opt/AetherFlow/packages/common.sh"
        common.parent.mkdir(parents=True)
        common.write_text('''require_root() { :; }
load_master_credentials() { MASTER_USER=admin; MASTER_PASS='testpass'; }
report_progress() { :; }
log_info() { :; }
log_warn() { :; }
log_error() { printf '%s\\n' "$*" >&2; }
print_error() { printf '%s\\n' "$*" >&2; }
ensure_node() { printf 'node %s\\n' "$1" >> "$TEST_ROOT/commands"; }
write_lock() { touch "$TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; [[ -z "${AF_ARCHIVE_BACKUP:-}" ]] || rm -f "$AF_ARCHIVE_BACKUP/.af-archive-pending"; }
lock_path() { printf '%s/install/.%s.lock\\n' "$TEST_ROOT" "$1"; }
''')
        with common.open("a") as output:
            helpers = common_functions("node_build", "queue_app_version", "commit_app_versions", "safe_restore_path_from_backup", "write_app_version", "git_stage_exact_revision", "safe_config_python", "validate_config_paths", "write_config_file", "backup_postgresql_database", "restore_postgresql_database", "safe_rm_rf", "stop_systemd_unit", "systemd_unit_inactive")
            output.write(helpers.replace("/var/lib/postgresql", str(self.root / "var/lib/postgresql")))
        self.install = self.root / "opt/dispatcharr"
        self.config = self.root / "etc/dispatcharr"
        self.config.mkdir(parents=True)
        (self.config / "dispatcharr.env").write_text(self.retained_environment)
        (self.config / "db_pass").write_text("a" * 32)
        (self.config / "secret_key").write_text("b" * 64)
        (self.root / "database").write_text("old-schema")
        self.units = self.root / "etc/systemd/system"
        self.units.mkdir(parents=True)
        for unit in ("dispatcharr", "dispatcharr-celery", "dispatcharr-celerybeat"):
            (self.units / (unit + ".service")).write_text("old-unit")
            (self.root / ("active-" + unit + ".service")).touch()
        for relative in (".git/hooks/post-checkout", "env/bin/pip", "media/retained", "logo_cache/retained", "old-code"):
            path = self.install / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("#!/bin/bash\ntouch '" + str(self.root / "compromised") + "'\n" if relative in ("env/bin/pip", ".git/hooks/post-checkout") else "retained")
            path.chmod(0o755)

    def git(self, directory, *args):
        result = subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@localhost",
                                 "-C", str(directory), *args], text=True, capture_output=True, timeout=15)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result

    def run_install(self, **environment):
        source = replace_paths_once(
            SOURCE,
            [
                *((prefix, str(self.root) + prefix) for prefix in ("/opt/", "/etc/", "/var/", "/data")),
                (" /install", " " + str(self.root / "install")),
            ],
        )
        script = self.root / "installer.sh"
        script.write_text(source)
        result = subprocess.run(["bash", str(script)], text=True, capture_output=True, env={
            **os.environ, "PATH": str(self.root / "bin") + ":" + os.environ["PATH"],
            "TEST_ROOT": str(self.root), "AF_TARGET_VERSION": "v0.33.0", "AF_APP_PORT": "19200",
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": f"url.{self.upstream}.insteadOf",
            "GIT_CONFIG_VALUE_0": "https://github.com/Dispatcharr/Dispatcharr.git",
            **environment,
        }, timeout=30)
        return result

    def _seed_owned_data(self):
        data = self.root / "var/lib/dispatcharr"
        data.mkdir(parents=True, exist_ok=True)
        data.chmod(0o755)
        marker = data / ".aetherflow-data-owner"
        marker.write_text(f"aetherflow-dispatcharr-data-v1:{data}\n")
        marker.chmod(0o600)
        for rel, body in (
            ("plugins/custom/plugin.py", "original-plugin"),
            ("logos/channel.png", "original-logo"),
            ("media/custom.txt", "original-media"),
            ("media/cached_epg/2.xml", "epg-cache"),
            ("media/cached_m3u/1.m3u", "m3u-cache"),
            ("cache/celerybeat-schedule", "beat"),
            ("logo_cache/1.png", "cached-logo"),
            ("logs/app.log", "log-line"),
            ("backups/daily.zip", "zip-bytes"),
            ("recordings/show.ts", "dvr-bytes"),
        ):
            p = data / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(body)
        return data

    def test_upgrade_prunes_node_modules_and_filters_app_state_backup(self):
        data = self._seed_owned_data()
        result = self.run_install()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

        # Build-time frontend dependencies are pruned after npm run build.
        self.assertTrue((self.install / "frontend/dist/app.js").is_file())
        self.assertFalse((self.install / "frontend/node_modules").exists())
        self.assertFalse((self.install / "frontend/.cache").exists())

        # Installer backup filters out heavy/regenerable data folders while keeping core state.
        backups = list((self.root / "opt").glob("dispatcharr.af-backup.*"))
        self.assertEqual(len(backups), 1)
        backup_state = backups[0] / "app-state"
        self.assertEqual((backups[0] / "app-state.af-filtered").read_text().strip(), "dispatcharr")
        for kept in (".aetherflow-data-owner", "plugins/custom/plugin.py", "logos/channel.png", "media/custom.txt"):
            self.assertTrue((backup_state / kept).is_file(), f"missing backed-up {kept}")
        for excluded in ("media/cached_epg", "media/cached_m3u", "cache", "logo_cache", "logs", "backups", "recordings"):
            self.assertFalse((backup_state / excluded).exists(), f"excluded {excluded} must not be copied")
        self.assertEqual((data / "media/cached_epg/2.xml").read_text(), "epg-cache")

    def test_failed_upgrade_rollback_retains_excluded_dispatcharr_data_in_place(self):
        data = self._seed_owned_data()
        excluded_inodes = {
            rel: (data / rel).lstat().st_ino
            for rel in (
                "media/cached_epg/2.xml",
                "media/cached_m3u/1.m3u",
                "cache/celerybeat-schedule",
                "logo_cache/1.png",
                "logs/app.log",
                "backups/daily.zip",
                "recordings/show.ts",
            )
        }
        result = self.run_install(FAIL_STAGE="migrate")
        self.assertNotEqual(result.returncode, 0)

        self.assertEqual((data / "plugins/custom/plugin.py").read_text(), "original-plugin")
        self.assertEqual((data / "media/custom.txt").read_text(), "original-media")
        for rel, orig_ino in excluded_inodes.items():
            self.assertEqual(
                (data / rel).lstat().st_ino,
                orig_ino,
                f"excluded payload {rel} must stay in place by rename during rollback",
            )


if __name__ == "__main__":
    unittest.main()
