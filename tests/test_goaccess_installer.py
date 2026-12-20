#!/usr/bin/env python3
"""Unit tests for the GoAccess marketplace installer and uninstaller.

Runs entirely against disposable temporary roots and mocked host commands;
never touches host /etc, /var, /opt, systemd, APT, or Apache.
"""
import json
import os
from pathlib import Path
import re
import socket
import stat
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "packages/package/install/installpackage-goaccess"
REMOVER = ROOT / "packages/package/remove/removepackage-goaccess"

import sys
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source  # noqa: E402


# Exact regexes from backend-rs/crates/af-runner/src/app_metadata/parsers.rs
# extract_runner_systemd_or_apache_port() to verify port resolution ordering.
RUNNER_ENV_PORT_RE = re.compile(
    r"""(?im)^\s*(?:Environment\s*=\s*["']?|export\s+)?(?:[A-Z0-9_]*_PORT|PORT)\s*=\s*["']?([0-9]{2,5})\b"""
)
RUNNER_ENV_BIND_RE = re.compile(
    r"""(?im)^\s*(?:Environment\s*=\s*["']?|export\s+)?(?:[A-Z0-9_]*_BIND|ASPNETCORE_URLS)\s*=\s*["']?(?:https?://)?[^:\s"']+:([0-9]{2,5})\b"""
)
RUNNER_CLI_PORT_FLAG_RE = re.compile(
    r"""(?i)(?:--(?:webservice-)?port|-port|-p)(?:\s+|=)["']?([0-9]{2,5})\b"""
)
RUNNER_CLI_ADDR_FLAG_RE = re.compile(
    r"""(?i)(?:--(?:web\.listen-address|rc-addr|bind|host|listen)|websockify[^\n]*?)(?:\s+|=)["']?(?:https?://)?(?:127\.0\.0\.1|0\.0\.0\.0|localhost|\*)?:([0-9]{2,5})\b"""
)


def simulate_runner_extract_unit_port(unit_text: str) -> int:
    for regex in (
        RUNNER_ENV_PORT_RE,
        RUNNER_ENV_BIND_RE,
        RUNNER_CLI_PORT_FLAG_RE,
        RUNNER_CLI_ADDR_FLAG_RE,
    ):
        match = regex.search(unit_text)
        if match:
            val = int(match.group(1))
            if 1 <= val <= 65535:
                return val
    return 0


# Real long-option tables verified from upstream GoAccess src/options.c for each distro version.
GOACCESS_LONG_OPTIONS_BY_VERSION = {
    "1:1.5.5-1": {
        "no-global-config", "log-format", "persist", "restore", "db-path",
        "real-time-html", "addr", "port", "ws-url", "origin", "exclude-ip",
        "html-custom-js", "anonymize-ip", "no-query-string", "keep-last",
        "ignore-panel",
    },
    "1:1.7-1": {
        "no-global-config", "log-format", "persist", "restore", "db-path",
        "real-time-html", "addr", "port", "ws-url", "origin", "exclude-ip",
        "html-custom-js", "anonymize-ip", "no-query-string", "keep-last",
        "ignore-panel", "ping-interval",
    },
    "1:1.8.1-1build3": {
        "no-global-config", "log-format", "persist", "restore", "db-path",
        "real-time-html", "addr", "port", "ws-url", "origin", "exclude-ip",
        "html-custom-js", "anonymize-ip", "no-query-string", "keep-last",
        "ignore-panel", "ping-interval",
    },
    "1:1.9.3-1+deb13u1": {
        "no-global-config", "log-format", "persist", "restore", "db-path",
        "real-time-html", "addr", "port", "ws-url", "origin", "exclude-ip",
        "html-custom-js", "anonymize-ip", "no-query-string", "keep-last",
        "ignore-panel", "ping-interval",
    },
}


MOCK_HOST_COMMAND = r'''#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys

root = Path(os.environ["TEST_ROOT"])
cmd = Path(sys.argv[0]).name
args = sys.argv[1:]
failure = os.environ.get("TEST_FAILURE", "")
pkg_version = os.environ.get("TEST_GOACCESS_VERSION", "1:1.7-1")

with (root / "commands.jsonl").open("a", encoding="utf-8") as fh:
    fh.write(json.dumps([cmd, *args]) + "\n")

dpkg_state_file = root / "dpkg-state.json"

def load_dpkg():
    if dpkg_state_file.exists():
        return json.loads(dpkg_state_file.read_text(encoding="utf-8"))
    return {}

def save_dpkg(data):
    dpkg_state_file.write_text(json.dumps(data), encoding="utf-8")

def unit_names(raw_args):
    out = []
    skip = False
    for entry in raw_args:
        if skip:
            skip = False
            continue
        if entry in ("-p", "-P", "--property"):
            skip = True
            continue
        if entry.startswith("-"):
            continue
        if entry.endswith((".service", ".timer", ".socket")):
            out.append(entry)
        else:
            out.append(entry + ".service")
    return out

if cmd == "apt-get":
    op = next((a for a in args if not a.startswith("-")), "")
    if op == "install":
        if failure == "apt-install":
            sys.exit(100)
        state = load_dpkg()
        for arg in args:
            if arg.startswith("-") or arg in ("install", "DPkg::Lock::Timeout=120"):
                continue
            pkg, sep, ver = arg.partition("=")
            if pkg in ("goaccess", "apache2"):
                state[pkg] = ver if sep else pkg_version
        save_dpkg(state)
    elif op in ("remove", "purge"):
        state = load_dpkg()
        for arg in args:
            if arg in state:
                state.pop(arg, None)
        save_dpkg(state)
    sys.exit(0)

elif cmd == "dpkg-query":
    state = load_dpkg()
    pkg = args[-1] if args else ""
    ver = state.get(pkg)
    if not ver:
        sys.exit(1)
    if any("db:Status-Status" in a for a in args):
        print(f"installed {ver}")
    else:
        print(ver)
    sys.exit(0)

elif cmd == "dpkg":
    if "--compare-versions" in args:
        sys.path.insert(0, os.environ["TEST_HELPERS_DIR"])
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    print("amd64")
    sys.exit(0)

elif cmd == "apache2ctl":
    if "configtest" in args:
        if failure == "configtest-once":
            marker = root / "configtest-failed-once"
            if not marker.exists():
                marker.touch()
                sys.stderr.write("Syntax error in mocked apache2ctl configtest\n")
                sys.exit(1)
        elif failure == "configtest":
            sys.stderr.write("Syntax error in mocked apache2ctl configtest\n")
            sys.exit(1)
    sys.exit(0)

elif cmd == "a2enmod":
    mods_enabled = root / "etc/apache2/mods-enabled"
    mods_enabled.mkdir(parents=True, exist_ok=True)
    for arg in args:
        if not arg.startswith("-"):
            (mods_enabled / f"{arg}.load").write_text(f"# mocked {arg}\n", encoding="utf-8")
    sys.exit(0)

elif cmd == "systemctl":
    op = args[0] if args else ""
    names = unit_names(args[1:])
    if op == "enable":
        for u in names:
            (root / f"enabled-{u}").touch()
            if "--now" in args:
                (root / f"active-{u}").touch()
    elif op == "disable":
        for u in names:
            (root / f"enabled-{u}").unlink(missing_ok=True)
            if "--now" in args:
                (root / f"active-{u}").unlink(missing_ok=True)
    elif op in ("start", "restart", "try-restart"):
        if failure == "service-start" and "af-goaccess.service" in names:
            sys.exit(1)
        if failure == "apache-rollback-restart-fail" and "apache2.service" in names:
            sys.exit(1)
        for u in names:
            if op == "try-restart" and not (root / f"active-{u}").exists():
                continue
            (root / f"active-{u}").touch()
    elif op == "reload":
        if failure == "apache-reload" and "apache2.service" in names:
            sys.exit(1)
        if failure == "apache-reload-dies" and "apache2.service" in names:
            # Simulate Apache parent exiting on graceful bind conflict; rollback must restart it.
            (root / "active-apache2.service").unlink(missing_ok=True)
            sys.exit(0)
        if failure == "apache-rollback-restart-fail" and "apache2.service" in names:
            (root / "active-apache2.service").unlink(missing_ok=True)
            sys.exit(0)
    elif op == "stop":
        for u in names:
            (root / f"active-{u}").unlink(missing_ok=True)
    elif op == "is-active":
        if failure in ("service-inactive", "service-failed") and "af-goaccess.service" in names:
            if "--quiet" not in args and "-q" not in args:
                print("failed" if failure == "service-failed" else "inactive")
            sys.exit(3)
        is_up = all((root / f"active-{u}").exists() for u in names)
        if "--quiet" not in args and "-q" not in args:
            print("active" if is_up else "inactive")
        sys.exit(0 if is_up else 3)
    elif op == "show":
        active = any((root / f"active-{u}").exists() for u in names)
        if "ExecMainPID" in args and "--value" in args:
            if failure == "service-failed" and "af-goaccess.service" in names:
                print("0")
            else:
                print("1234" if active else "0")
        elif "NRestarts" in args and "--value" in args:
            if failure == "service-crashloop" and "af-goaccess.service" in names:
                counter_file = root / "nrestarts-count"
                count = int(counter_file.read_text(encoding="utf-8")) if counter_file.exists() else 0
                counter_file.write_text(str(count + 1), encoding="utf-8")
                print(str(count))
            else:
                print("0")
        else:
            if failure == "service-failed" and "af-goaccess.service" in names:
                active_state = "failed"
            else:
                active_state = "active" if active else "inactive"
            print("LoadState=loaded")
            print("ActiveState=" + active_state)
            print("MainPID=" + ("1234" if active_state == "active" else "0"))
            print("UnitFileState=disabled")
    sys.exit(0)

elif cmd == "curl":
    url = next((a for a in reversed(args) if a.startswith(("http://", "https://"))), "")
    ws_port = os.environ.get("TEST_EXPECT_WS_PORT", "8511")
    is_ws_probe = f":{ws_port}/" in url or url.endswith(f":{ws_port}")
    if is_ws_probe:
        if failure == "ws-down":
            if any("-w" == a for a in args):
                print("000")
            sys.exit(7)
        if any("-w" == a for a in args):
            # Real GoAccess responds HTTP 400 to a plain HTTP probe on the WS port.
            print("400")
        sys.exit(0)
    if failure == "readiness":
        sys.exit(22)
    if any("-w" == a for a in args):
        print("200")
    else:
        report = root / "var/lib/goaccess/html/index.html"
        if report.is_file():
            sys.stdout.write(report.read_text(encoding="utf-8"))
        else:
            sys.stdout.write("<!doctype html><html><body>GoAccess OK</body></html>\n")
    sys.exit(0)

elif cmd == "id":
    users_file = root / "users.json"
    users = json.loads(users_file.read_text(encoding="utf-8")) if users_file.exists() else []
    target_user = args[-1] if args else ""
    if target_user in users:
        print("999")
        sys.exit(0)
    sys.exit(1)

elif cmd == "useradd":
    users_file = root / "users.json"
    users = json.loads(users_file.read_text(encoding="utf-8")) if users_file.exists() else []
    target_user = args[-1] if args else ""
    if target_user and target_user not in users:
        users.append(target_user)
        users_file.write_text(json.dumps(users), encoding="utf-8")
    sys.exit(0)

elif cmd == "userdel":
    users_file = root / "users.json"
    users = json.loads(users_file.read_text(encoding="utf-8")) if users_file.exists() else []
    target_user = args[-1] if args else ""
    if target_user in users:
        users.remove(target_user)
        users_file.write_text(json.dumps(users), encoding="utf-8")
    sys.exit(0)

elif cmd == "getent":
    if args and args[0] == "passwd":
        users_file = root / "users.json"
        users = json.loads(users_file.read_text(encoding="utf-8")) if users_file.exists() else []
        if len(args) > 1 and args[1] in users:
            print(f"{args[1]}:x:999:999::/var/lib/goaccess:/usr/sbin/nologin")
            sys.exit(0)
        sys.exit(2)
    sys.exit(2)

elif cmd == "setfacl":
    if failure == "setfacl-unsupported":
        sys.stderr.write("setfacl: Operation not supported\n")
        sys.exit(1)
    sys.exit(0)

elif cmd == "chown":
    sys.exit(0)

else:
    sys.exit(0)
'''


def rewrite_paths(text: str, root: Path) -> str:
    prefixes = (
        "/usr/local", "/usr/bin", "/usr/sbin", "/usr/share", "/usr/lib",
        "/opt", "/var", "/etc", "/srv", "/mnt", "/install", "/tmp", "/run",
        "/home", "/root", "/data",
    )
    pattern = re.compile(
        r"(?<![\w/.-])(" + "|".join(re.escape(p) for p in prefixes) + r")(?=/|[^\w.-]|$)"
    )
    return pattern.sub(lambda m: str(root) + m.group(0), text)


class GoAccessInstallerTests(unittest.TestCase):
    def setUp(self):
        self.tmpdir = tempfile.TemporaryDirectory(prefix="af-goaccess-test-", dir="/var/tmp")
        self.addCleanup(self.tmpdir.cleanup)
        self.root = Path(self.tmpdir.name)
        self.mock_bin = self.root / "mock-bin"
        self.mock_bin.mkdir()

        for rel in (
            "packages/package/install",
            "packages/package/remove",
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "etc/apache2/sites-available",
            "etc/apache2/sites-enabled",
            "etc/apache2/conf-available",
            "etc/apache2/conf-enabled",
            "etc/apache2/mods-available",
            "etc/apache2/mods-enabled",
            "var/log/aetherflow",
            "var/log/apache2",
            "var/lib",
            "var/backups",
            "install",
            "tmp",
            "usr/bin",
            "usr/sbin",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        # Apache already active on the host (with an unrelated vhost) so reload vs stop is exercised.
        (self.root / "active-apache2.service").touch()
        self.unrelated_vhost = self.root / "etc/apache2/sites-available/other-app.conf"
        self.unrelated_vhost.write_text(
            "<VirtualHost 127.0.0.1:9999>\n    DocumentRoot /var/www/other\n</VirtualHost>\n",
            encoding="utf-8",
        )

        # Realistic Apache vhost_combined log file.
        self.default_log = self.root / "var/log/apache2/other_vhosts_access.log"
        self.default_log.write_text(
            'app.example.test:443 203.0.113.10 - - [17/Dec/2026:01:00:00 +0000] "GET / HTTP/1.1" 200 1234 "-" "Mozilla/5.0"\n',
            encoding="utf-8",
        )

        # Install full Python mock for stateful host commands.
        python_mocked_cmds = (
            "apt-get", "dpkg", "dpkg-query", "systemctl", "apache2ctl",
            "a2enmod", "curl", "id", "useradd", "userdel", "getent",
            "chown", "setfacl", "runuser",
        )
        for name in python_mocked_cmds:
            for d in (self.mock_bin, self.root / "usr/bin", self.root / "usr/sbin"):
                target = d / name
                target.write_text(MOCK_HOST_COMMAND, encoding="utf-8")
                target.chmod(0o755)

        # Lightweight /bin/sh shims for trivial commands to avoid Python startup overhead under load.
        sh_shims = {
            "sleep": "#!/bin/sh\nexit 0\n",
            "mountpoint": "#!/bin/sh\nexit 1\n",
            "groupdel": "#!/bin/sh\nexit 0\n",
            "a2ensite": "#!/bin/sh\nexit 0\n",
            "a2dissite": "#!/bin/sh\nexit 0\n",
        }
        for name, body in sh_shims.items():
            for d in (self.mock_bin, self.root / "usr/bin", self.root / "usr/sbin"):
                target = d / name
                target.write_text(body, encoding="utf-8")
                target.chmod(0o755)

        # Wrap python3 so regular unit tests never bind real host ports 8510/8511,
        # while dedicated port-probe tests opt into the real probe via TEST_REAL_PORT_PROBE=1.
        python3_shim = (
            "#!/bin/sh\n"
            'if [ "${TEST_REAL_PORT_PROBE:-0}" != "1" ] && [ "$#" -eq 4 ] && [ "$1" = "-I" ] && [ "$2" = "-" ] '
            '&& { [ "$3" = "127.0.0.1" ] || [ "$3" = "0.0.0.0" ]; }; then\n'
            "    cat >/dev/null\n"
            '    case ",${TEST_BUSY_PORTS:-}," in\n'
            '        *",$4,"*)\n'
            '            printf "ERROR: TCP port %s:%s is already in use.\\n" "$3" "$4" >&2\n'
            "            exit 1\n"
            "            ;;\n"
            "    esac\n"
            "    exit 0\n"
            "fi\n"
            f'exec "{sys.executable}" "$@"\n'
        )
        py_shim_path = self.mock_bin / "python3"
        py_shim_path.write_text(python3_shim, encoding="utf-8")
        py_shim_path.chmod(0o755)

        # Build rebased common.sh with real shared library helpers.
        source = read_common_sh_source()
        fn_names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        helpers = rewrite_paths(
            common_functions(*(n for n in fn_names if n != "seed_jellyfin_master_user")),
            self.root,
        )
        overrides = r'''
set -euo pipefail
umask 077
LOCK_DIR="$TEST_ROOT/install"
: "${AF_TEST_DISABLE_DETACHED_HELPERS:=1}"
export AF_TEST_DISABLE_DETACHED_HELPERS
require_root() { :; }
load_master_credentials() { :; }
af_logged() { "$@" >>"${LOGFILE:-/dev/null}" 2>&1; }
get_base_domain() { printf '%s\n' "${TEST_BASE_DOMAIN-example.test}"; }
'''
        (self.root / "packages/common.sh").write_text(helpers + overrides, encoding="utf-8")
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(helpers + overrides, encoding="utf-8")

        self.install_script = self.root / "packages/package/install/installpackage-goaccess"
        self.install_script.write_text(rewrite_paths(INSTALLER.read_text(encoding="utf-8"), self.root), encoding="utf-8")
        self.install_script.chmod(0o755)

        self.remove_script = self.root / "packages/package/remove/removepackage-goaccess"
        self.remove_script.write_text(rewrite_paths(REMOVER.read_text(encoding="utf-8"), self.root), encoding="utf-8")
        self.remove_script.chmod(0o755)

    def _base_env(self, **extra):
        env = {
            **os.environ,
            "PATH": f"{self.mock_bin}:/usr/bin:/bin",
            "TEST_ROOT": str(self.root),
            "TEST_HELPERS_DIR": str(ROOT / "tests"),
            "TEST_BASE_DOMAIN": "example.test",
            "TEST_GOACCESS_VERSION": "1:1.7-1",
            "TEST_EXPECT_WS_PORT": str(extra.get("AF_GOACCESS_WS_PORT", "8511")),
            "AETHERFLOW_INSTALL_ROOT": str(self.root),
            "AETHERFLOW_APACHE_ROOT": str(self.root / "etc/apache2"),
            "AF_READINESS_ATTEMPTS": "2",
            "TMPDIR": str(self.root / "tmp"),
        }
        for k, v in extra.items():
            if v is None:
                env.pop(k, None)
            else:
                env[k] = str(v)
        return env

    def run_install(self, **env):
        return subprocess.run(
            ["/bin/bash", str(self.install_script)],
            env=self._base_env(**env),
            stdin=subprocess.DEVNULL,
            text=True,
            capture_output=True,
            timeout=180,
        )

    def run_remove(self, **env):
        return subprocess.run(
            ["/bin/bash", str(self.remove_script)],
            env=self._base_env(**env),
            stdin=subprocess.DEVNULL,
            text=True,
            capture_output=True,
            timeout=180,
        )

    def commands(self):
        path = self.root / "commands.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def dpkg_state(self):
        path = self.root / "dpkg-state.json"
        if not path.exists():
            return {}
        return json.loads(path.read_text(encoding="utf-8"))

    def test_fresh_install_vhost_filename_unit_port_ordering_hardening_and_privacy_defaults(self):
        # Pre-enable proxy so guarded a2enmod only enables missing modules.
        (self.root / "etc/apache2/mods-enabled/proxy.load").write_text("# already enabled\n", encoding="utf-8")

        res = self.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones and receipts.
        self.assertIn("[PROGRESS:100]", res.stdout)
        self.assertTrue((self.root / "install/.goaccess.lock").is_file())
        self.assertEqual((self.root / "var/lib/goaccess/.af-version").read_text(encoding="utf-8").strip(), "1:1.7-1")
        self.assertEqual((self.root / "var/lib/goaccess/.af-apt-owned").read_text(encoding="utf-8").strip(), "1")

        # Main systemd unit contents, port-line ordering, and scoped log sandboxing.
        unit = (self.root / "etc/systemd/system/af-goaccess.service").read_text(encoding="utf-8")
        self.assertEqual(simulate_runner_extract_unit_port(unit), 8510)
        self.assertLess(unit.index("Environment=AF_GOACCESS_HTTP_PORT=8510"), unit.index("--port=8511"))
        self.assertIn("User=af-goaccess\n", unit)
        self.assertIn("Group=af-goaccess\n", unit)
        self.assertIn("SupplementaryGroups=adm\n", unit)
        self.assertIn("UMask=0027\n", unit)
        self.assertIn("StandardInput=null\n", unit)
        self.assertIn("KillSignal=SIGTERM\n", unit)
        self.assertIn("TimeoutStopSec=120\n", unit)
        self.assertIn("NoNewPrivileges=yes\n", unit)
        self.assertIn("CapabilityBoundingSet=\n", unit)
        self.assertIn("AmbientCapabilities=\n", unit)
        self.assertIn("ProtectSystem=strict\n", unit)
        self.assertIn("ProtectHome=true\n", unit)
        self.assertIn("PrivateTmp=yes\n", unit)
        self.assertIn("PrivateDevices=yes\n", unit)
        self.assertIn("RestrictSUIDSGID=yes\n", unit)
        self.assertIn(f"TemporaryFileSystem={self.root}/var/log:ro\n", unit)
        self.assertIn(f"BindReadOnlyPaths={self.root}/var/log/apache2\n", unit)
        self.assertIn("InaccessiblePaths=-/run/log/journal -/var/log/journal\n", unit)
        rw_lines = [line for line in unit.splitlines() if line.startswith("ReadWritePaths=")]
        self.assertEqual(
            rw_lines,
            [f"ReadWritePaths={self.root}/var/lib/goaccess/db {self.root}/var/lib/goaccess/html"],
        )

        # 20-aetherflow-goaccess.conf drop-in overrides 10-aetherflow-sandbox.conf safely.
        dropin = (self.root / "etc/systemd/system/af-goaccess.service.d/20-aetherflow-goaccess.conf").read_text(encoding="utf-8")
        self.assertIn("UMask=0027\n", dropin)
        self.assertIn("ProtectHome=true\n", dropin)
        self.assertIn("ReadWritePaths=\n", dropin)
        self.assertIn(
            f"ReadWritePaths={self.root}/var/lib/goaccess/db {self.root}/var/lib/goaccess/html\n",
            dropin,
        )

        # Daily persistence checkpoint timer & service created and enabled (N3);
        # legacy rotate timer/service absent; no unsandboxed install-time runuser static parse.
        ckpt_service = (self.root / "etc/systemd/system/af-goaccess-checkpoint.service").read_text(encoding="utf-8")
        self.assertIn("Type=oneshot\n", ckpt_service)
        self.assertIn("After=af-goaccess.service logrotate.service\n", ckpt_service)
        self.assertIn("StandardInput=null\n", ckpt_service)
        self.assertIn(f"ExecStart={self.root}/usr/bin/systemctl try-restart af-goaccess.service\n", ckpt_service)

        ckpt_timer = (self.root / "etc/systemd/system/af-goaccess-checkpoint.timer").read_text(encoding="utf-8")
        self.assertIn("OnCalendar=*-*-* 02:30:00\n", ckpt_timer)
        self.assertIn("Persistent=true\n", ckpt_timer)
        self.assertIn("Unit=af-goaccess-checkpoint.service\n", ckpt_timer)
        self.assertIn("WantedBy=timers.target\n", ckpt_timer)
        self.assertTrue((self.root / "enabled-af-goaccess-checkpoint.timer").exists())
        self.assertTrue((self.root / "active-af-goaccess-checkpoint.timer").exists())

        self.assertFalse((self.root / "etc/systemd/system/af-goaccess-rotate.timer").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-goaccess-rotate.service").exists())
        self.assertFalse((self.root / "etc/logrotate.d").exists())
        self.assertFalse(any(c[0] == "runuser" for c in self.commands()))

        # Privacy, retention, ping, referrer suppression, loopback exclusion, and automatic WS helper flags.
        exec_line = next(line for line in unit.splitlines() if line.startswith("ExecStart="))
        self.assertIn("--no-global-config", exec_line)
        self.assertIn("--log-format=VCOMBINED", exec_line)
        self.assertIn("--persist", exec_line)
        self.assertIn("--restore", exec_line)
        self.assertIn(f"--db-path={self.root}/var/lib/goaccess/db", exec_line)
        self.assertIn(f"-o {self.root}/var/lib/goaccess/html/index.html", exec_line)
        self.assertIn("--real-time-html", exec_line)
        self.assertIn("--addr=127.0.0.1", exec_line)
        self.assertIn("--port=8511", exec_line)
        self.assertIn("--origin=http://127.0.0.1:8510", exec_line)
        self.assertIn("--html-custom-js=/af-ws.js", exec_line)
        self.assertIn("--anonymize-ip", exec_line)
        self.assertIn("--no-query-string", exec_line)
        self.assertIn("--ignore-panel=REFERRERS", exec_line)
        self.assertIn("--ignore-panel=KEYPHRASES", exec_line)
        self.assertIn("--keep-last=90", exec_line)
        self.assertIn("--exclude-ip=127.0.0.1", exec_line)
        self.assertIn("--exclude-ip=::1", exec_line)
        self.assertIn("--ping-interval=60", exec_line)
        self.assertIn(str(self.default_log), exec_line)

        env_text = (self.root / "etc/goaccess/aetherflow.env").read_text(encoding="utf-8")
        self.assertIn("AF_GOACCESS_REFERRERS=0\n", env_text)
        self.assertIn("AF_GOACCESS_EXCLUDE_LOOPBACK=1\n", env_text)

        # Apache listener & non-colliding backend VirtualHost (NOT sites-available/goaccess.conf!).
        listen_conf = (self.root / "etc/apache2/conf-available/aetherflow-goaccess-listen.conf").read_text(encoding="utf-8")
        self.assertEqual(listen_conf.strip(), "Listen 127.0.0.1:8510")
        self.assertTrue((self.root / "etc/apache2/conf-enabled/aetherflow-goaccess-listen.conf").is_symlink())
        self.assertFalse((self.root / "etc/apache2/sites-available/goaccess.conf").exists())
        self.assertFalse((self.root / "etc/apache2/sites-enabled/goaccess.conf").exists())

        vhost = (self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").read_text(encoding="utf-8")
        self.assertIn("# Managed by AetherFlow GoAccess installer", vhost)
        self.assertIn("<VirtualHost 127.0.0.1:8510>", vhost)
        self.assertIn("CustomLog /dev/null combined", vhost)
        self.assertIn(f"DocumentRoot {self.root}/var/lib/goaccess/html", vhost)
        self.assertIn("ProxyRequests Off", vhost)
        self.assertIn("ProxyPass /ws ws://127.0.0.1:8511/", vhost)
        self.assertIn("ProxyPassReverse /ws ws://127.0.0.1:8511/", vhost)
        self.assertIn("<Location /ws>", vhost)
        self.assertIn("Require expr", vhost)
        self.assertIn('RequestHeader set Origin "http://127.0.0.1:8510"', vhost)
        self.assertIn(f"Alias /af-ws.js {self.root}/var/lib/goaccess/af-ws.js", vhost)
        self.assertIn("Options None", vhost)
        self.assertIn("AllowOverride None", vhost)
        self.assertIn('<LocationMatch "^/(?!$|index\\.html$|af-ws\\.js$|ws(?:/|$))">', vhost)
        self.assertTrue((self.root / "etc/apache2/sites-enabled/aetherflow-goaccess-backend.conf").is_symlink())

        # Helper JS exists and builds ws/wss URL from window.location.
        ws_js = (self.root / "var/lib/goaccess/af-ws.js").read_text(encoding="utf-8")
        self.assertIn("window.location.hostname", ws_js)
        self.assertIn('"/ws"', ws_js)

        # Guarded a2enmod skipped already-enabled `proxy` and enabled missing modules.
        a2enmod_calls = [c for c in self.commands() if c[0] == "a2enmod"]
        self.assertEqual(len(a2enmod_calls), 1)
        self.assertNotIn("proxy", a2enmod_calls[0][1:])
        for mod in ("proxy_http", "proxy_wstunnel", "headers", "alias"):
            self.assertIn(mod, a2enmod_calls[0][1:])

        # Permissions, placeholder HTML, no-dereference chown, and /etc/goaccess untouched.
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/goaccess").stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/goaccess/db").stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/goaccess/html").stat().st_mode), 0o2750)
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/goaccess/html/index.html").stat().st_mode), 0o640)
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/goaccess/af-ws.js").stat().st_mode), 0o644)
        self.assertEqual(stat.S_IMODE((self.root / "etc/goaccess/aetherflow.env").stat().st_mode), 0o640)
        self.assertIn("GoAccess Real-Time Analytics", (self.root / "var/lib/goaccess/html/index.html").read_text(encoding="utf-8"))

        chown_calls = [c for c in self.commands() if c[0] == "chown"]
        self.assertIn(["chown", "-h", "root:root", f"{self.root}/var/lib/goaccess"], chown_calls)
        self.assertIn(["chown", "-h", "af-goaccess:af-goaccess", f"{self.root}/var/lib/goaccess/db"], chown_calls)
        self.assertIn(["chown", "-h", "af-goaccess:www-data", f"{self.root}/var/lib/goaccess/html"], chown_calls)
        self.assertIn(["chown", "-h", "af-goaccess:www-data", f"{self.root}/var/lib/goaccess/html/index.html"], chown_calls)
        self.assertFalse(any(f"{self.root}/etc/goaccess" in c for c in chown_calls))

        # setfacl was invoked for default ACL on html dir.
        setfacl_calls = [c for c in self.commands() if c[0] == "setfacl"]
        self.assertTrue(any(f"{self.root}/var/lib/goaccess/html" in c for c in setfacl_calls))

        # Apache was reloaded, never stopped; HTTP readiness uses range sample + 256 MiB fallback cap (N8).
        cmds = self.commands()
        self.assertIn(["apache2ctl", "configtest"], cmds)
        self.assertIn(["systemctl", "reload", "apache2"], cmds)
        self.assertFalse(any(c[0] == "systemctl" and c[1] == "stop" and "apache2" in c for c in cmds))
        http_curls = [c for c in cmds if c[0] == "curl" and "http://127.0.0.1:8510/" in c]
        self.assertTrue(http_curls)
        self.assertIn("-r", http_curls[0])
        self.assertIn("0-65535", http_curls[0])
        self.assertIn("268435456", http_curls[0])
        self.assertNotIn("4194304", http_curls[0])

    def test_setfacl_unsupported_falls_back_gracefully_to_dropin_and_setgid(self):
        res = self.run_install(TEST_FAILURE="setfacl-unsupported")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((self.root / "etc/systemd/system/af-goaccess.service.d/20-aetherflow-goaccess.conf").is_file())
        self.assertEqual(stat.S_IMODE((self.root / "var/lib/goaccess/html").stat().st_mode), 0o2750)

    def test_legacy_vhost_migration_only_when_marked_and_preserves_operator_vhost(self):
        # 1. Operator's custom goaccess.conf (without AetherFlow marker/signature) MUST be preserved.
        op_vhost = self.root / "etc/apache2/sites-available/goaccess.conf"
        op_link = self.root / "etc/apache2/sites-enabled/goaccess.conf"
        op_body = "<VirtualHost *:8088>\n    ServerName stats.operator.local\n    DocumentRoot /var/www/custom-stats\n</VirtualHost>\n"
        op_vhost.write_text(op_body, encoding="utf-8")
        op_link.symlink_to("../sites-available/goaccess.conf")

        res = self.run_install()
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(op_vhost.read_text(encoding="utf-8"), op_body)
        self.assertTrue(op_link.is_symlink())
        self.assertTrue((self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").is_file())

        # 2. Legacy AetherFlow-written goaccess.conf IS migrated/removed.
        legacy_body = (
            "<VirtualHost 127.0.0.1:8510>\n"
            f"    DocumentRoot {self.root}/var/lib/goaccess/html\n"
            "    ProxyPass /ws ws://127.0.0.1:8511/\n"
            '    <LocationMatch "^/(?!$|index\\.html$|ws(?:/|$))">\n'
            "        Require all denied\n"
            "    </LocationMatch>\n"
            "</VirtualHost>\n"
        )
        op_vhost.write_text(legacy_body, encoding="utf-8")
        res2 = self.run_install(AF_PACKAGE_ACTION="reinstall")
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertFalse(op_vhost.exists())
        self.assertFalse(op_link.exists())
        self.assertTrue((self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").is_file())

    def test_symlink_and_hardlink_refusal_under_data_dir(self):
        # Baseline install first.
        ok = self.run_install()
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)

        # 1. Symlinked db/ -> victim dir must be rejected without modifying victim dir mode.
        victim_dir = self.root / "var/lib/victim-dir"
        victim_dir.mkdir(mode=0o755)
        victim_dir.chmod(0o755)
        db_dir = self.root / "var/lib/goaccess/db"
        db_dir.rmdir()
        db_dir.symlink_to(victim_dir)

        bad_db = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(bad_db.returncode, 0)
        self.assertEqual(stat.S_IMODE(victim_dir.stat().st_mode), 0o755)
        db_dir.unlink()
        db_dir.mkdir(mode=0o700)

        # 2. Symlinked html/ -> victim dir must be rejected.
        html_dir = self.root / "var/lib/goaccess/html"
        (html_dir / "index.html").unlink()
        html_dir.rmdir()
        html_dir.symlink_to(victim_dir)

        bad_html = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(bad_html.returncode, 0)
        self.assertEqual(stat.S_IMODE(victim_dir.stat().st_mode), 0o755)
        html_dir.unlink()
        html_dir.mkdir(mode=0o2750)

        # 3. Symlinked index.html -> victim root file (0600) must be rejected without modifying victim file.
        victim_file = self.root / "var/lib/victim-secret"
        victim_file.write_text("root-secret\n", encoding="utf-8")
        victim_file.chmod(0o600)
        report = html_dir / "index.html"
        report.symlink_to(victim_file)

        bad_report = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(bad_report.returncode, 0)
        self.assertEqual(stat.S_IMODE(victim_file.stat().st_mode), 0o600)
        report.unlink()

        # 4. Hardlinked index.html (nlink == 2) must be rejected.
        os.link(victim_file, report)
        bad_hardlink = self.run_install(AF_PACKAGE_ACTION="update")
        self.assertNotEqual(bad_hardlink.returncode, 0)
        self.assertEqual(stat.S_IMODE(victim_file.stat().st_mode), 0o600)

    def test_privacy_retention_and_ws_origin_overrides_persisted_and_validated(self):
        # Reject invalid ports (leading zeros, privileged, >65535) and invalid WS URLs/origins/keep-last.
        invalid_cases = [
            ("leading_zero_http_port", {"AF_APP_PORT": "08510"}),
            ("privileged_http_port", {"AF_APP_PORT": "80"}),
            ("too_high_http_port", {"AF_APP_PORT": "65536"}),
            ("leading_zero_ws_port", {"AF_GOACCESS_WS_PORT": "08511"}),
            ("too_high_ws_port", {"AF_GOACCESS_WS_PORT": "70000"}),
            ("port_collision", {"AF_APP_PORT": "8610", "AF_GOACCESS_WS_PORT": "8610"}),
            ("portless_ws_url", {"AF_GOACCESS_WS_URL": "wss://goaccess.example.test/ws"}),
            ("zero_port_ws_url", {"AF_GOACCESS_WS_URL": "wss://goaccess.example.test:0/ws"}),
            ("leading_zero_ws_url", {"AF_GOACCESS_WS_URL": "wss://goaccess.example.test:0443/ws"}),
            ("overflow_port_ws_url", {"AF_GOACCESS_WS_URL": "wss://goaccess.example.test:65536/ws"}),
            ("overflow_port_origin", {"AF_GOACCESS_ORIGIN": "https://goaccess.example.test:65536"}),
            ("leading_zero_origin_port", {"AF_GOACCESS_ORIGIN": "https://goaccess.example.test:0443"}),
            ("bad_anonymize", {"AF_GOACCESS_ANONYMIZE_IP": "maybe"}),
            ("bad_no_query_string", {"AF_GOACCESS_NO_QUERY_STRING": "sometimes"}),
            ("bad_referrers", {"AF_GOACCESS_REFERRERS": "maybe"}),
            ("bad_exclude_loopback", {"AF_GOACCESS_EXCLUDE_LOOPBACK": "sometimes"}),
            ("leading_zero_keep_last", {"AF_GOACCESS_KEEP_LAST": "090"}),
            ("too_large_keep_last", {"AF_GOACCESS_KEEP_LAST": "4000"}),
        ]
        for label, extra in invalid_cases:
            with self.subTest(case=label):
                bad = self.run_install(**extra)
                self.assertNotEqual(bad.returncode, 0, f"{label} should have failed")
                self.assertFalse((self.root / "install/.goaccess.lock").exists())

        # Install with explicit overrides for all settings + custom operator key in aetherflow.env.
        res1 = self.run_install(
            AF_APP_PORT="8610",
            AF_GOACCESS_WS_PORT="8611",
            AF_GOACCESS_ANONYMIZE_IP="0",
            AF_GOACCESS_NO_QUERY_STRING="0",
            AF_GOACCESS_REFERRERS="1",
            AF_GOACCESS_EXCLUDE_LOOPBACK="0",
            AF_GOACCESS_KEEP_LAST="30",
            AF_GOACCESS_WS_URL="wss://stats.custom.test:443/ws",
            AF_GOACCESS_ORIGIN="https://stats.custom.test",
            TEST_GOACCESS_VERSION="1:1.7-1",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        unit1 = (self.root / "etc/systemd/system/af-goaccess.service").read_text(encoding="utf-8")
        self.assertEqual(simulate_runner_extract_unit_port(unit1), 8610)
        self.assertNotIn("--anonymize-ip", unit1)
        self.assertNotIn("--no-query-string", unit1)
        self.assertNotIn("--ignore-panel=REFERRERS", unit1)
        self.assertNotIn("--ignore-panel=KEYPHRASES", unit1)
        self.assertNotIn("--exclude-ip=127.0.0.1", unit1)
        self.assertNotIn("--exclude-ip=::1", unit1)
        self.assertIn("--keep-last=30", unit1)
        self.assertIn("--ws-url=wss://stats.custom.test:443/ws", unit1)
        self.assertIn("--origin=https://stats.custom.test", unit1)
        self.assertNotIn("--html-custom-js=", unit1)

        vhost1 = (self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").read_text(encoding="utf-8")
        self.assertIn("tolower('https://stats.custom.test')", vhost1)
        self.assertNotIn("RequestHeader set Origin", vhost1)
        self.assertNotIn("Alias /af-ws.js", vhost1)

        # Add custom operator variable + DB sentinel, then run update with ALL override env vars unset.
        env_path = self.root / "etc/goaccess/aetherflow.env"
        env_path.write_text(env_path.read_text(encoding="utf-8") + "TZ=America/New_York\n", encoding="utf-8")
        db_sentinel = self.root / "var/lib/goaccess/db/operator-analytics.db"
        db_sentinel.write_text("persisted-metrics-v1\n", encoding="utf-8")

        res2 = self.run_install(
            AF_PACKAGE_ACTION="update",
            TEST_GOACCESS_VERSION="1:1.9.3-1+deb13u1",
            TEST_EXPECT_WS_PORT="8611",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        # Every persisted override AND custom operator key AND DB sentinel MUST be preserved!
        env_after = env_path.read_text(encoding="utf-8")
        self.assertIn("TZ=America/New_York\n", env_after)
        self.assertIn("AF_GOACCESS_HTTP_PORT=8610\n", env_after)
        self.assertIn("AF_GOACCESS_WS_PORT=8611\n", env_after)
        self.assertIn("AF_GOACCESS_ANONYMIZE_IP=0\n", env_after)
        self.assertIn("AF_GOACCESS_NO_QUERY_STRING=0\n", env_after)
        self.assertIn("AF_GOACCESS_REFERRERS=1\n", env_after)
        self.assertIn("AF_GOACCESS_EXCLUDE_LOOPBACK=0\n", env_after)
        self.assertIn("AF_GOACCESS_KEEP_LAST=30\n", env_after)
        self.assertIn("AF_GOACCESS_WS_URL=wss://stats.custom.test:443/ws\n", env_after)
        self.assertIn("AF_GOACCESS_ORIGIN=https://stats.custom.test\n", env_after)
        self.assertEqual(db_sentinel.read_text(encoding="utf-8"), "persisted-metrics-v1\n")

        unit2 = (self.root / "etc/systemd/system/af-goaccess.service").read_text(encoding="utf-8")
        self.assertEqual(simulate_runner_extract_unit_port(unit2), 8610)
        self.assertIn("--ws-url=wss://stats.custom.test:443/ws", unit2)
        self.assertIn("--origin=https://stats.custom.test", unit2)
        self.assertNotIn("--anonymize-ip", unit2)
        self.assertNotIn("--no-query-string", unit2)
        self.assertNotIn("--ignore-panel=REFERRERS", unit2)
        self.assertNotIn("--ignore-panel=KEYPHRASES", unit2)
        self.assertNotIn("--exclude-ip=127.0.0.1", unit2)
        self.assertNotIn("--exclude-ip=::1", unit2)
        self.assertIn("--keep-last=30", unit2)

        # Resetting WS_URL and ORIGIN back to 'auto' and toggling referrers/loopback back works.
        res3 = self.run_install(
            AF_PACKAGE_ACTION="reinstall",
            AF_GOACCESS_WS_URL="auto",
            AF_GOACCESS_ORIGIN="auto",
            AF_GOACCESS_REFERRERS="0",
            AF_GOACCESS_EXCLUDE_LOOPBACK="1",
            AF_GOACCESS_KEEP_LAST="0",
            TEST_GOACCESS_VERSION="1:1.9.3-1+deb13u1",
            TEST_EXPECT_WS_PORT="8611",
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        unit3 = (self.root / "etc/systemd/system/af-goaccess.service").read_text(encoding="utf-8")
        self.assertIn("--html-custom-js=/af-ws.js", unit3)
        self.assertIn("--origin=http://127.0.0.1:8610", unit3)
        self.assertIn("--ignore-panel=REFERRERS", unit3)
        self.assertIn("--ignore-panel=KEYPHRASES", unit3)
        self.assertIn("--exclude-ip=127.0.0.1", unit3)
        self.assertIn("--exclude-ip=::1", unit3)
        self.assertNotIn("--keep-last=", unit3)

    def test_auto_shift_ws_port_when_app_port_matches_default_ws_port(self):
        res = self.run_install(AF_APP_PORT="8511", TEST_EXPECT_WS_PORT="8512")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        unit = (self.root / "etc/systemd/system/af-goaccess.service").read_text(encoding="utf-8")
        self.assertEqual(simulate_runner_extract_unit_port(unit), 8511)
        self.assertIn("--port=8512", unit)
        vhost = (self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").read_text(encoding="utf-8")
        self.assertIn("<VirtualHost 127.0.0.1:8511>", vhost)
        self.assertIn("ProxyPass /ws ws://127.0.0.1:8512/", vhost)

    def test_log_file_override_validation_rejects_percent_control_and_unsafe_paths(self):
        outside_file = self.root / "var/log/syslog"
        outside_file.write_text("secret\n", encoding="utf-8")
        symlink_log = self.root / "var/log/apache2/evil.log"
        symlink_log.symlink_to(outside_file)
        sub_dir = self.root / "var/log/apache2/subdir"
        sub_dir.mkdir()
        symlink_dir = self.root / "var/log/apache2/linkdir"
        symlink_dir.symlink_to(self.root / "var/log")

        unsafe_cases = [
            ("outside_dir", str(outside_file)),
            ("traversal", f"{self.root}/var/log/apache2/../syslog"),
            ("relative", "other_vhosts_access.log"),
            ("symlink_file", str(symlink_log)),
            ("symlink_parent", f"{symlink_dir}/syslog"),
            ("directory_not_file", str(sub_dir)),
            ("nonexistent_override", f"{self.root}/var/log/apache2/does-not-exist.log"),
            ("systemd_specifier_percent", f"{self.root}/var/log/apache2/%h.log"),
            ("control_char", f"{self.root}/var/log/apache2/bad\x01.log"),
            ("del_char", f"{self.root}/var/log/apache2/bad\x7f.log"),
        ]
        for label, bad_path in unsafe_cases:
            with self.subTest(case=label):
                res = self.run_install(AF_GOACCESS_LOG_FILE=bad_path)
                self.assertNotEqual(res.returncode, 0, f"{label} should have been rejected")
                self.assertFalse((self.root / "install/.goaccess.lock").exists())
                self.assertFalse((self.root / "etc/systemd/system/af-goaccess.service").exists())

        custom_log = self.root / "var/log/apache2/custom_vhost.log"
        custom_log.write_text(self.default_log.read_text(encoding="utf-8"), encoding="utf-8")
        ok = self.run_install(AF_GOACCESS_LOG_FILE=str(custom_log))
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        self.assertIn(str(custom_log), (self.root / "etc/systemd/system/af-goaccess.service").read_text(encoding="utf-8"))
        self.assertIn(f"AF_GOACCESS_LOG_FILE={custom_log}\n", (self.root / "etc/goaccess/aetherflow.env").read_text(encoding="utf-8"))

    def _alloc_free_ephemeral_port(self) -> int:
        s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            s.bind(("127.0.0.1", 0))
            return s.getsockname()[1]
        finally:
            s.close()

    def test_port_conflict_precheck_blocks_busy_http_and_ws_ports_and_allows_time_wait(self):
        # All cases run the REAL Python port probe against OS-assigned ephemeral ports (never 8510/8511).
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind(("127.0.0.1", 0))
        sock.listen(1)
        self.addCleanup(sock.close)
        busy_port = sock.getsockname()[1]

        free_port = self._alloc_free_ephemeral_port()
        while free_port == busy_port:
            free_port = self._alloc_free_ephemeral_port()

        # 1. Busy HTTP port fails before touching Apache or APT (even with SO_REUSEADDR on the probe).
        res_http = self.run_install(
            TEST_REAL_PORT_PROBE="1",
            AF_APP_PORT=str(busy_port),
            AF_GOACCESS_WS_PORT=str(free_port),
            TEST_EXPECT_WS_PORT=str(free_port),
        )
        self.assertNotEqual(res_http.returncode, 0)
        self.assertIn("already in use", res_http.stderr)
        self.assertFalse((self.root / "etc/apache2/conf-available/aetherflow-goaccess-listen.conf").exists())
        self.assertFalse((self.root / "install/.goaccess.lock").exists())

        # 2. AF_APACHE_LISTEN_ALL=1 pre-checks 0.0.0.0 and still detects the real listener (N10).
        res_all = self.run_install(
            TEST_REAL_PORT_PROBE="1",
            AF_APACHE_LISTEN_ALL="1",
            AF_APP_PORT=str(busy_port),
            AF_GOACCESS_WS_PORT=str(free_port),
            TEST_EXPECT_WS_PORT=str(free_port),
        )
        self.assertNotEqual(res_all.returncode, 0)
        self.assertIn(f"0.0.0.0:{busy_port} is already in use", res_all.stderr)

        # 3. A disabled conf-available listen file (no conf-enabled symlink) MUST NOT skip the pre-check (N10).
        listen_avail = self.root / "etc/apache2/conf-available/aetherflow-goaccess-listen.conf"
        listen_avail.write_text(f"Listen 127.0.0.1:{busy_port}\n", encoding="utf-8")
        res_disabled = self.run_install(
            TEST_REAL_PORT_PROBE="1",
            AF_APP_PORT=str(busy_port),
            AF_GOACCESS_WS_PORT=str(free_port),
            TEST_EXPECT_WS_PORT=str(free_port),
        )
        self.assertNotEqual(res_disabled.returncode, 0)
        self.assertIn("already in use", res_disabled.stderr)
        listen_avail.unlink()

        # 4. Busy WS port fails before touching Apache or APT.
        res_ws = self.run_install(
            TEST_REAL_PORT_PROBE="1",
            AF_APP_PORT=str(free_port),
            AF_GOACCESS_WS_PORT=str(busy_port),
            TEST_EXPECT_WS_PORT=str(busy_port),
        )
        self.assertNotEqual(res_ws.returncode, 0)
        self.assertIn("already in use", res_ws.stderr)
        self.assertFalse((self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").exists())
        self.assertFalse((self.root / "install/.goaccess.lock").exists())

        # 5. TIME_WAIT on the WS port (server answered 400 and closed first, like GoAccess) MUST NOT block install (N1).
        srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind(("127.0.0.1", 0))
        srv.listen(4)
        tw_port = srv.getsockname()[1]
        cli = socket.create_connection(("127.0.0.1", tw_port), timeout=5)
        try:
            cli.sendall(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            conn, _ = srv.accept()
            try:
                conn.recv(1024)
                conn.sendall(b"HTTP/1.1 400 Invalid Request\r\n\r\n")
            finally:
                conn.close()
            cli.recv(1024)
        finally:
            cli.close()
            srv.close()
        time.sleep(0.05)

        free_http = self._alloc_free_ephemeral_port()
        while free_http in (busy_port, tw_port):
            free_http = self._alloc_free_ephemeral_port()

        res_tw = self.run_install(
            TEST_REAL_PORT_PROBE="1",
            AF_APP_PORT=str(free_http),
            AF_GOACCESS_WS_PORT=str(tw_port),
            TEST_EXPECT_WS_PORT=str(tw_port),
        )
        self.assertEqual(res_tw.returncode, 0, res_tw.stdout + res_tw.stderr)
        self.assertTrue((self.root / "install/.goaccess.lock").is_file())

    def test_readiness_ws_down_and_crashloop_rollback_restores_apt_and_disables_fresh_unit(self):
        # 1. Fresh install where Apache HTTP is 200 but WS port 8511 refuses connection -> full rollback!
        res_ws = self.run_install(TEST_FAILURE="ws-down")
        self.assertNotEqual(res_ws.returncode, 0)
        self.assertIn("WebSocket listener did not become ready", res_ws.stderr)
        self.assertFalse((self.root / "install/.goaccess.lock").exists())
        self.assertFalse((self.root / "var/lib/goaccess/.af-version").exists())
        self.assertFalse((self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-goaccess.service").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-goaccess-checkpoint.timer").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-goaccess-checkpoint.service").exists())
        # Newly enabled fresh unit MUST be disabled so no dangling .wants symlink remains.
        self.assertFalse((self.root / "enabled-af-goaccess.service").exists())
        self.assertFalse((self.root / "enabled-af-goaccess-checkpoint.timer").exists())
        # APT rollback removed freshly installed goaccess package.
        self.assertNotIn("goaccess", self.dpkg_state())

        # 1b. Service enters failed state with 180s readiness budget -> MUST fail fast without polling WS 180 times (N4).
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        res_failed = self.run_install(TEST_FAILURE="service-failed", AF_READINESS_ATTEMPTS="180")
        self.assertNotEqual(res_failed.returncode, 0)
        self.assertIn("entered failed state", res_failed.stderr)
        ws_curls = [c for c in self.commands() if c[0] == "curl" and ":8511/" in " ".join(c)]
        self.assertEqual(len(ws_curls), 0, f"Expected immediate fail-fast without WS curl polling, got {ws_curls}")
        self.assertFalse((self.root / "install/.goaccess.lock").exists())
        self.assertNotIn("goaccess", self.dpkg_state())

        # 2. Valid install of 1:1.7-1, then failed update (service crash-looping) -> rolls back APT + state + Apache.
        ok = self.run_install(TEST_GOACCESS_VERSION="1:1.7-1")
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        (self.root / "var/lib/goaccess/db/HISTORY.db").write_text("v1-history\n", encoding="utf-8")

        failed_loop = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8710",
            TEST_GOACCESS_VERSION="1:1.9.3-1+deb13u1",
            TEST_FAILURE="service-crashloop",
        )
        self.assertNotEqual(failed_loop.returncode, 0)
        self.assertIn("crash-looped", failed_loop.stderr)
        self.assertEqual((self.root / "var/lib/goaccess/.af-version").read_text(encoding="utf-8").strip(), "1:1.7-1")
        self.assertEqual(self.dpkg_state().get("goaccess"), "1:1.7-1")
        self.assertEqual((self.root / "var/lib/goaccess/db/HISTORY.db").read_text(encoding="utf-8"), "v1-history\n")
        self.assertIn(
            "Listen 127.0.0.1:8510",
            (self.root / "etc/apache2/conf-available/aetherflow-goaccess-listen.conf").read_text(encoding="utf-8"),
        )

        # 3. Fresh HTTP readiness failure -> rollback.
        ok_rem = self.run_remove(DELETE_DATA="true")
        self.assertEqual(ok_rem.returncode, 0, ok_rem.stdout + ok_rem.stderr)
        res_http = self.run_install(TEST_FAILURE="readiness")
        self.assertNotEqual(res_http.returncode, 0)
        self.assertFalse((self.root / "install/.goaccess.lock").exists())
        self.assertNotIn("goaccess", self.dpkg_state())

    def test_apache_rollback_restarts_stopped_apache_and_incomplete_rollback_preserves_backup(self):
        # 1. Valid install, then update where forward reload causes Apache to exit -> rollback restores & restarts Apache!
        ok = self.run_install(AF_APP_PORT="8510", TEST_GOACCESS_VERSION="1:1.7-1")
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        prev_vhost = (self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").read_text(encoding="utf-8")
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")

        died = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8610",
            TEST_GOACCESS_VERSION="1:1.9.3-1+deb13u1",
            TEST_FAILURE="apache-reload-dies",
        )
        self.assertNotEqual(died.returncode, 0)
        self.assertEqual(
            (self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").read_text(encoding="utf-8"),
            prev_vhost,
        )
        self.assertEqual(self.dpkg_state().get("goaccess"), "1:1.7-1")
        self.assertTrue((self.root / "active-apache2.service").exists())
        cmds = self.commands()
        self.assertIn(["systemctl", "restart", "apache2"], cmds)

        # 2. Incomplete rollback (restart also fails) -> emits AF_DIAG_FAILURE incomplete_rollback AND preserves backup on disk!
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        inc = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8610",
            TEST_GOACCESS_VERSION="1:1.9.3-1+deb13u1",
            TEST_FAILURE="apache-rollback-restart-fail",
        )
        self.assertNotEqual(inc.returncode, 0)
        combined = inc.stdout + inc.stderr
        self.assertIn("incomplete_rollback", combined)
        match = re.search(r"preserved at (\S+\.apache-recovery)", combined)
        self.assertIsNotNone(match, f"Expected preserved apache-recovery backup path in output:\n{combined}")
        preserved_path = Path(match.group(1))
        self.assertTrue(preserved_path.is_dir(), f"Preserved backup directory was deleted: {preserved_path}")

    def test_distro_versions_flags_target_version_preflight_and_distro_conffile_safety(self):
        # Seed distro-owned /etc/goaccess conffiles; failed fresh install MUST NOT delete them.
        etc_ga = self.root / "etc/goaccess"
        etc_ga.mkdir(parents=True, exist_ok=True)
        distro_conf = etc_ga / "goaccess.conf"
        distro_conf.write_text("# distro goaccess.conf\n", encoding="utf-8")

        fail_fresh = self.run_install(TEST_FAILURE="ws-down")
        self.assertNotEqual(fail_fresh.returncode, 0)
        self.assertTrue(distro_conf.is_file(), "Distro /etc/goaccess/goaccess.conf must not be deleted on rollback")
        self.assertFalse((etc_ga / "aetherflow.env").exists())

        # Version older than 1.4 rejected fail closed.
        old_ver = self.run_install(TEST_GOACCESS_VERSION="1:1.3-1")
        self.assertNotEqual(old_ver.returncode, 0)
        self.assertIn("minimum supported version (1.4)", old_ver.stderr)

        # Table-driven validation of every emitted long flag across all 4 real distro versions.
        for distro_ver in ("1:1.5.5-1", "1:1.7-1", "1:1.8.1-1build3", "1:1.9.3-1+deb13u1"):
            with self.subTest(version=distro_ver):
                ok = self.run_install(TEST_GOACCESS_VERSION=distro_ver)
                self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
                unit = (self.root / "etc/systemd/system/af-goaccess.service").read_text(encoding="utf-8")
                exec_line = next(line for line in unit.splitlines() if line.startswith("ExecStart="))
                flags = set(re.findall(r"--([a-z0-9-]+)(?:=|\s|$)", exec_line))
                allowed = GOACCESS_LONG_OPTIONS_BY_VERSION[distro_ver]
                self.assertTrue(flags.issubset(allowed), f"Unsupported flags for {distro_ver}: {flags - allowed}")
                if distro_ver == "1:1.5.5-1":
                    self.assertNotIn("ping-interval", flags)
                else:
                    self.assertIn("ping-interval", flags)

        # AF_TARGET_VERSION downgrade preflight MUST reject BEFORE stopping running af-goaccess.service!
        self.assertTrue((self.root / "active-af-goaccess.service").exists())
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        downgrade = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="1:1.7-1",
            TEST_GOACCESS_VERSION="1:1.7-1",
        )
        self.assertNotEqual(downgrade.returncode, 0)
        self.assertTrue((self.root / "active-af-goaccess.service").exists(), "Preflight rejection must not stop service")
        self.assertFalse(
            any(c[0] == "systemctl" and c[1] == "stop" and "af-goaccess.service" in c for c in self.commands())
        )

        # Explicit AF_ALLOW_DOWNGRADE=1 with exact AF_TARGET_VERSION succeeds.
        allow_down = self.run_install(
            AF_PACKAGE_ACTION="update",
            AF_TARGET_VERSION="1:1.7-1",
            AF_ALLOW_DOWNGRADE="1",
            TEST_GOACCESS_VERSION="1:1.7-1",
        )
        self.assertEqual(allow_down.returncode, 0, allow_down.stdout + allow_down.stderr)
        self.assertEqual((self.root / "var/lib/goaccess/.af-version").read_text(encoding="utf-8").strip(), "1:1.7-1")

    def test_remover_configtest_failure_continues_and_respects_apt_ownership(self):
        # 1. Install when AetherFlow installs goaccess -> APT owned = 1.
        ok = self.run_install()
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)

        db_sentinel = self.root / "var/lib/goaccess/db/persisted.db"
        db_sentinel.write_text("keep-me-on-retained-uninstall\n", encoding="utf-8")
        log_before = self.default_log.read_text(encoding="utf-8")
        log_inode_before = self.default_log.stat().st_ino
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")

        # Retained uninstall with an unrelated Apache configtest failure MUST still complete cleanly!
        rem = self.run_remove(DELETE_DATA="false", TEST_FAILURE="configtest")
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        self.assertFalse((self.root / "install/.goaccess.lock").exists())
        self.assertTrue((self.root / "install/.goaccess.retained").is_file())
        self.assertFalse((self.root / "etc/apache2/sites-available/aetherflow-goaccess-backend.conf").exists())
        self.assertFalse((self.root / "etc/apache2/conf-available/aetherflow-goaccess-listen.conf").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-goaccess.service").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-goaccess-checkpoint.timer").exists())
        self.assertFalse((self.root / "etc/systemd/system/af-goaccess-checkpoint.service").exists())
        self.assertFalse((self.root / "enabled-af-goaccess-checkpoint.timer").exists())
        self.assertFalse((self.root / "active-af-goaccess-checkpoint.timer").exists())
        self.assertFalse((self.root / "var/lib/goaccess/.af-apt-owned").exists())
        self.assertEqual(db_sentinel.read_text(encoding="utf-8"), "keep-me-on-retained-uninstall\n")
        self.assertTrue((self.root / "etc/goaccess/aetherflow.env").is_file())
        rem_cmds = self.commands()
        self.assertTrue(any(c[0] == "apt-get" and "remove" in c and "goaccess" in c for c in rem_cmds))
        self.assertNotIn(["systemctl", "reload", "apache2"], rem_cmds)
        self.assertEqual(self.default_log.stat().st_ino, log_inode_before)
        self.assertEqual(self.default_log.read_text(encoding="utf-8"), log_before)

        # Removing again when goaccess is already not-installed skips apt-get cleanly.
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        rem_again = self.run_remove(DELETE_DATA="true")
        self.assertEqual(rem_again.returncode, 0, rem_again.stdout + rem_again.stderr)
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()))
        self.assertFalse((self.root / "var/lib/goaccess").exists())
        self.assertFalse((self.root / "etc/goaccess/aetherflow.env").exists())

        # 2. Pre-existing operator-installed goaccess APT package -> installer records .af-apt-owned=0
        #    and remover MUST NOT apt-remove or apt-purge goaccess, nor delete distro /etc/goaccess/goaccess.conf!
        (self.root / "dpkg-state.json").write_text(json.dumps({"goaccess": "1:1.7-1"}), encoding="utf-8")
        etc_ga = self.root / "etc/goaccess"
        etc_ga.mkdir(parents=True, exist_ok=True)
        distro_conf = etc_ga / "goaccess.conf"
        distro_conf.write_text("# operator distro config\n", encoding="utf-8")

        ok_pre = self.run_install()
        self.assertEqual(ok_pre.returncode, 0, ok_pre.stdout + ok_pre.stderr)
        self.assertEqual((self.root / "var/lib/goaccess/.af-apt-owned").read_text(encoding="utf-8").strip(), "0")
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")

        purge_pre = self.run_remove(DELETE_DATA="true")
        self.assertEqual(purge_pre.returncode, 0, purge_pre.stdout + purge_pre.stderr)
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()), "Must not apt-remove pre-existing goaccess")
        self.assertEqual(self.dpkg_state().get("goaccess"), "1:1.7-1")
        self.assertTrue(distro_conf.is_file(), "Must preserve distro /etc/goaccess/goaccess.conf")
        self.assertFalse((etc_ga / "aetherflow.env").exists())
        self.assertFalse((self.root / "var/lib/goaccess").exists())
        self.assertEqual(self.default_log.stat().st_ino, log_inode_before)
        self.assertTrue(self.unrelated_vhost.is_file())

    def test_retained_uninstall_resets_apt_ownership_so_later_operator_install_is_preserved(self):
        # N6: 1. Fresh install -> AetherFlow installs goaccess -> .af-apt-owned=1.
        ok1 = self.run_install()
        self.assertEqual(ok1.returncode, 0, ok1.stdout + ok1.stderr)
        self.assertEqual((self.root / "var/lib/goaccess/.af-apt-owned").read_text(encoding="utf-8").strip(), "1")
        self.assertEqual(self.dpkg_state().get("goaccess"), "1:1.7-1")

        # 2. Retained uninstall removes goaccess via apt AND deletes .af-apt-owned.
        rem1 = self.run_remove(DELETE_DATA="false")
        self.assertEqual(rem1.returncode, 0, rem1.stdout + rem1.stderr)
        self.assertNotIn("goaccess", self.dpkg_state())
        self.assertFalse((self.root / "var/lib/goaccess/.af-apt-owned").exists())

        # 3. Operator later installs goaccess manually for their own use.
        (self.root / "dpkg-state.json").write_text(json.dumps({"goaccess": "1:1.7-1"}), encoding="utf-8")

        # 4. Operator reinstalls AetherFlow GoAccess -> MUST detect operator ownership (.af-apt-owned=0).
        ok2 = self.run_install()
        self.assertEqual(ok2.returncode, 0, ok2.stdout + ok2.stderr)
        self.assertEqual((self.root / "var/lib/goaccess/.af-apt-owned").read_text(encoding="utf-8").strip(), "0")

        # 5. Next AetherFlow uninstall (retained or purge) MUST NOT remove the operator's goaccess package.
        (self.root / "commands.jsonl").write_text("", encoding="utf-8")
        rem2 = self.run_remove(DELETE_DATA="false")
        self.assertEqual(rem2.returncode, 0, rem2.stdout + rem2.stderr)
        self.assertFalse(any(c[0] == "apt-get" for c in self.commands()), "Must not apt-remove operator-installed goaccess")
        self.assertEqual(self.dpkg_state().get("goaccess"), "1:1.7-1")

class GoAccessCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "goaccess")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
