#!/usr/bin/env python3
"""TailRemote install, update, failure and removal flows against a synthetic host."""

from __future__ import annotations

import ctypes
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import (  # noqa: E402
    find_unrebased_host_paths,
    rebase_host_paths,
    shell_mock,
    stage_common_sh_into,
)

REPO = "LewisOrton/tailremote"
DNS = "desk.example.ts.net"

# One program stands in for every host command. State lives in small files under $FAKE_ROOT/state,
# so the commands an install runs dozens of times are answered in sh; the rest goes to FAKE_TOOLS.
FAKE_HOST = shell_mock(r"""
name=${0##*/}
: "${FAKE_ROOT:=${0%/bin/*}}"
CALL_LOG=$FAKE_ROOT/calls.jsonl
S=$FAKE_ROOT/state
unit=$FAKE_ROOT/etc/systemd/system/$FAKE_UNIT.service
log_call "$name" "$@"

case $name in
    dpkg)
        [ "$1" != --print-architecture ] || { /usr/bin/cat "$S/arch"; exit 0; }
        compare_versions "$@" ;;
    dpkg-query)
        for word; do package=$word; done
        [ -f "$S/pkg/$package" ] || exit 1
        read -r status version < "$S/pkg/$package"
        for word; do
            case $word in -f=*) print_dpkg_format "${word#-f=}" "$status" "$version" ;; esac
        done
        exit 0 ;;
    dpkg-deb)
        [ "$1" = -f ] || exit 2
        /usr/bin/sed -n "s/^$3: //p" "$2"
        exit 0 ;;
    apt-cache)
        [ "$1" = show ] && [ -e "$S/available/$2" ]
        exit ;;
    systemctl)
        [ "$1" != --quiet ] || shift
        action=$1
        shift
        case $action in
            is-active) [ -e "$S/running" ] && code=0 || code=3
                case " $* " in *' --quiet '*) ;; *) [ "$code" = 0 ] && echo active || echo inactive ;; esac
                exit "$code" ;;
            stop) /usr/bin/rm -f "$S/running" ;;
            start | restart)
                # Like a Type=simple unit: the job succeeds even when the process dies right away.
                [ -e "$unit" ] || exit 5
                [ -e "$S/start-fails" ] || : > "$S/running" ;;
            show)
                [ -e "$S/running" ] && active=active sub=running pid=42 || active=inactive sub=dead pid=0
                [ -e "$unit" ] && load=loaded || load=not-found
                for word; do
                    case $word in
                        --property=LoadState) echo "LoadState=$load" ;;
                        --property=ActiveState) echo "ActiveState=$active" ;;
                        --property=SubState) echo "SubState=$sub" ;;
                        --property=MainPID) echo "MainPID=$pid" ;;
                        --property=*) echo "${word#--property=}=" ;;
                    esac
                done ;;
        esac
        exit 0 ;;
    id)
        [ "$1" = -u ] && [ -n "${2:-}" ] || exec /usr/bin/id "$@"
        [ -e "$S/accounts/$2" ] || exit 1
        echo 997
        exit 0 ;;
    getent)
        case $1 in
            group) [ -e "$S/groups/$2" ] && echo "$2:x:44:" ;;
            passwd) [ -e "$S/accounts/$2" ] && read -r home < "$S/accounts/$2" && echo "$2:x:997:997::$home:/usr/sbin/nologin" ;;
            *) exit 2 ;;
        esac || exit 2
        exit 0 ;;
    useradd)
        for word; do
            [ "${account:-}" != --home-dir ] || home=$word
            account=$word
        done
        echo "$home" > "$S/accounts/$account"
        : > "$S/groups/$account"
        exit 0 ;;
    usermod) exit 0 ;;
    userdel) [ ! -e "$S/leftover" ] || exit 8; /usr/bin/rm -f "$S/accounts/$1"; exit 0 ;;
    groupdel) /usr/bin/rm -f "$S/groups/$1"; exit 0 ;;
    install)
        # Not root: drop the ownership options and let the real install make the paths.
        set -- "$@" --end
        while [ "$1" != --end ]; do
            case $1 in
                -o | -g) shift 2 ;;
                *) set -- "$@" "$1"; shift ;;
            esac
        done
        shift
        /usr/bin/install "$@" || exit
        [ ! -e "$S/after-install" ] || . "$S/after-install"
        exit 0 ;;
    runuser)
        # Not root: stand in for the account by refusing paths in its home that lead out of it.
        read -r home < "$S/accounts/$2"
        shift 3
        for word; do
            case $word in "$home"/*) ;; *) continue ;; esac
            case $(/usr/bin/realpath -m "$word") in "$home"/*) ;; *) echo "$word: Permission denied" >&2; exit 1 ;; esac
        done
        PATH=/usr/bin:/bin exec "$@" ;;
    chown | loginctl) exit 0 ;;
    pkill) [ -e "$S/leftover" ] && /usr/bin/rm "$S/leftover"; exit ;;
    sleep) exit 0 ;;
    timeout) shift; exec "$@" ;;
esac
exec "$FAKE_ROOT/fake-tools" "$name" "$@"
""")

# APT, downloads and Tailscale, which need real argument parsing or JSON.
FAKE_TOOLS = r'''#!/usr/bin/python3 -IS
import json, os, sys
from pathlib import Path

root = Path(os.environ["FAKE_ROOT"])
S = root / "state"
name, args = sys.argv[1], sys.argv[2:]


def operands(words):
    out, skip = [], False
    for word in words:
        if skip:
            skip = False
        elif word in ("-o", "-t", "-c"):
            skip = True
        elif not word.startswith("-"):
            out.append(word)
    return out


if name == "apt-get":
    words = operands(args)
    action, packages = words[0], words[1:]
    if action == "update":
        sys.exit(0)
    if action == "install":
        if (S / "apt-fails").exists():
            sys.exit(100)
        for package in packages:
            if package.endswith(".deb"):
                fields = dict(line.split(": ", 1) for line in Path(package).read_text().splitlines())
                (S / "pkg" / fields["Package"]).write_text("installed %s\n" % fields["Version"])
                binary = root / "usr/bin" / fields["Package"]
                binary.parent.mkdir(parents=True, exist_ok=True)
                binary.write_text("binary %s\n" % fields["Version"])
                (root / "usr/share/tailremote").mkdir(parents=True, exist_ok=True)
            else:
                package = package.split("=")[0]
                state = S / "pkg" / package
                if not state.exists() or not state.read_text().startswith("installed"):
                    state.write_text("installed 1.0\n")
        sys.exit(0)
    for package in packages:
        state = S / "pkg" / package
        if not state.exists():
            continue
        if action == "purge":
            state.unlink()
        else:
            state.write_text("config-files " + state.read_text().split()[1] + "\n")
        if package == "tailremote":
            (root / "usr/bin/tailremote").unlink(missing_ok=True)
    sys.exit(0)

if name == "curl":
    url = output = write_out = ""
    previous = ""
    for word in args:
        if previous in ("-o", "--output"):
            output = word
        elif previous in ("-w", "--write-out"):
            write_out = word
        if word.startswith(("http://", "https://")):
            url = word
        previous = word
    if url.startswith(("http://127.0.0.1:", "https://127.0.0.1:")):
        running = (S / "running").exists()
        code = (S / "http_code").read_text().strip() if running else "000"
        sys.stdout.write(write_out.replace("%{http_code}", code))
        sys.exit(0 if running else 7)
    api = "https://api.github.com/repos/%s/releases/" % os.environ["FAKE_REPO"]
    if url == api + "latest":
        body = S / "release.json"
    elif url.startswith(api + "tags/"):
        body = S / "releases" / (url.rsplit("/", 1)[1] + ".json")
    elif url.startswith("https://github.com/%s/releases/download/" % os.environ["FAKE_REPO"]):
        body = S / "assets" / url.rsplit("/", 1)[1]
    else:
        sys.exit("unexpected URL " + url)
    if not body.exists():
        sys.stderr.write("curl: (22) The requested URL returned error: 404\n")
        sys.exit(22)
    if output:
        Path(output).write_bytes(body.read_bytes())
    else:
        sys.stdout.buffer.write(body.read_bytes())
    sys.exit(0)

if name == "tailscale":
    serve_path = S / "serve.json"
    serve = json.loads(serve_path.read_text())
    if args == ["status", "--json"]:
        status = S / "ts-status.json"
        if not status.exists():
            sys.exit("failed to connect to local tailscaled")
        print(status.read_text())
        sys.exit(0)
    if args == ["serve", "status", "--json"]:
        if (S / "serve-status-fails").exists():
            sys.exit("failed to connect to local tailscaled")
        print(json.dumps(serve))
        sys.exit(0)
    if args[0] == "serve":
        port = next(a.split("=", 1)[1] for a in args if a.startswith("--https="))
        if args[-1] == "off":
            serve.get("TCP", {}).pop(port, None)
            serve.get("Web", {}).pop("%s:%s" % (os.environ["FAKE_DNS"], port), None)
        else:
            target = args[-1]
            fails = S / "serve-fails"
            if fails.exists() and fails.read_text().strip() in ("", target):
                sys.exit("serve config denied")
            if (S / "serve-wrong-target").exists():
                target = "http://127.0.0.1:1"
            serve.setdefault("TCP", {})[port] = {"HTTPS": True}
            serve.setdefault("Web", {})["%s:%s" % (os.environ["FAKE_DNS"], port)] = {"Handlers": {"/": {"Proxy": target}}}
        serve_path.write_text(json.dumps(serve))
        sys.exit(0)

raise SystemExit("unexpected host command: %s %s" % (name, args))
'''

FAKE_COMMANDS = (
    "apt-get", "apt-cache", "dpkg", "dpkg-query", "dpkg-deb", "systemctl", "curl", "tailscale",
    "id", "getent", "useradd", "usermod", "userdel", "groupdel", "install", "chown", "sleep", "timeout",
    "loginctl", "pkill", "runuser",
)

# common.sh resets PATH, so the fakes are put first again before anything runs.
STUBS = r'''
export PATH="${FAKE_ROOT}/bin:/usr/bin:/bin"
require_root() { :; }
check_disk_space() { :; }
wait_for_service_ready() { :; }
'''


def landlock_limits_ports():
    """Linux 6.7 and newer (Landlock ABI 4) can limit which TCP ports a process listens on."""
    create_ruleset, version_flag = 444, 1
    return ctypes.CDLL(None).syscall(create_ruleset, None, ctypes.c_size_t(0), version_flag) >= 4


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class FakeHost:
    app = "tailremote"
    unit = None
    repo = REPO
    package_name = "tailremote"
    asset_name = "tailremote_{version}_{arch}.deb"
    stubs = STUBS

    def __init__(self, test):
        self.test = test
        self.root = Path(tempfile.mkdtemp(prefix=f"af-{self.app}-")).resolve()
        test.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        self.port = free_port()
        for directory in ("state/pkg", "state/available", "state/accounts", "state/groups", "state/releases",
                          "state/assets", "etc/systemd/system", "var/lib/aetherflow", "install", "bin"):
            (self.root / directory).mkdir(parents=True)
        self.write("etc/os-release", "ID=debian\nVERSION_ID=\"13\"\nVERSION_CODENAME=trixie\n")
        self.write("state/arch", "amd64\n")
        self.write("state/http_code", "403\n")
        self.write("state/serve.json", "{}")
        self.write("state/available/libx264-164", "")
        self.write("state/groups/video", "")
        self.tailnet()
        self.release("2.4.0")
        fake = self.root / "bin/apt-get"
        fake.write_text(FAKE_HOST)
        fake.chmod(0o755)
        tools = self.root / "fake-tools"
        tools.write_text(FAKE_TOOLS)
        tools.chmod(0o755)
        for command in FAKE_COMMANDS[1:]:
            (self.root / "bin" / command).symlink_to(fake)
        stage_common_sh_into(self.root / "packages", rebase_root=self.root)
        for action in ("install", "remove"):
            source = (ROOT / f"packages/package/{action}/{action}package-{self.app}").read_text()
            source = rebase_host_paths(source, self.root)
            test.assertEqual(find_unrebased_host_paths(source, self.root), [])
            before, loaded, after = source.partition("/packages/common.sh\nfi\n")
            test.assertTrue(loaded)
            target = self.root / f"packages/package/{action}/{action}package-{self.app}"
            target.parent.mkdir(parents=True)
            target.write_text(before + loaded + self.stubs + after)

    def path(self, relative):
        return self.root / relative

    def write(self, relative, text):
        self.path(relative).parent.mkdir(parents=True, exist_ok=True)
        self.path(relative).write_text(text)

    def flag(self, name, on=True):
        if on:
            self.write(f"state/{name}", "")
        else:
            self.path(f"state/{name}").unlink(missing_ok=True)

    def tailnet(self, state="Running", dns=DNS + ".", certs=(DNS,)):
        self.write("state/ts-status.json", json.dumps({
            "BackendState": state, "Self": {"DNSName": dns}, "CertDomains": list(certs) if certs is not None else None,
        }))

    def release(self, version, latest=True, digest=True, arch="amd64"):
        name = self.asset_name.format(version=version, arch=arch)
        body = f"Package: {self.package_name}\nVersion: {version}\nArchitecture: {arch}\n"
        self.write(f"state/assets/{name}", body)
        asset = {
            "name": name,
            "browser_download_url": f"https://github.com/{self.repo}/releases/download/v{version}/{name}",
        }
        if digest:
            asset["digest"] = "sha256:" + hashlib.sha256(body.encode()).hexdigest()
        release = json.dumps({"tag_name": f"v{version}", "assets": [asset]})
        self.write(f"state/releases/v{version}.json", release)
        if latest:
            self.write("state/release.json", release)

    def package(self, name):
        state = self.path(f"state/pkg/{name}")
        return tuple(state.read_text().split()) if state.exists() else None

    @property
    def serve(self):
        return json.loads(self.path("state/serve.json").read_text())

    def handler(self, port):
        site = self.serve.get("Web", {}).get(f"{DNS}:{port}")
        return site["Handlers"]["/"]["Proxy"] if site else None

    def calls(self, *prefix):
        log = self.path("calls.jsonl")
        lines = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
        return [line for line in lines if line[:len(prefix)] == list(prefix)]

    def run(self, action="install", **extra):
        self.path("calls.jsonl").unlink(missing_ok=True)
        script = "remove" if action == "remove" else "install"
        env = {k: v for k, v in os.environ.items() if not k.startswith(("AF_", "AETHERFLOW_", "GITHUB_", "TAILREMOTE_"))}
        for key in ("LOCK_DIR", "LOGFILE", "DELETE_DATA"):
            env.pop(key, None)
        env.update({
            "PATH": f"{self.root}/bin:/usr/bin:/bin",
            "FAKE_ROOT": str(self.root),
            "FAKE_UNIT": self.unit or f"af-{self.app}",
            "FAKE_REPO": self.repo,
            "FAKE_DNS": DNS,
            "LOCK_DIR": str(self.root / "install"),
            "AF_TRANSACTION_ROOT": str(self.root / "var/backups/tx"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
            "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "AF_PACKAGE_ACTION": action,
            "AF_READINESS_ATTEMPTS": "3",
            "MASTER_USER": "admin",
            "MASTER_PASS": "correct-horse-battery-9",
            **extra,
        })
        if action != "remove":
            env.setdefault("AF_TAILREMOTE_PORT", str(self.port))
        return subprocess.run(
            ["bash", str(self.path(f"packages/package/{script}/{script}package-{self.app}"))],
            env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120,
        )


class TailRemoteInstallerTests(unittest.TestCase):
    def ok(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout + result.stderr

    def failed(self, result, message):
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0, output)
        self.assertIn(message, output)
        return output

    def installed(self, **extra):
        host = FakeHost(self)
        self.ok(host.run(**extra))
        return host

    def assert_untouched(self, host):
        self.assertEqual(host.calls("apt-get"), [])
        self.assertEqual([c for c in host.calls("tailscale") if c[1:3] != ["status", "--json"]
                          and c[1:4] != ["serve", "status", "--json"]], [])
        self.assertFalse(host.path("install/.tailremote.lock").exists())
        self.assertFalse(host.path("etc/systemd/system/af-tailremote.service").exists())

    def test_fresh_install_runs_one_unprivileged_unit_published_only_on_the_tailnet(self):
        host = FakeHost(self)
        output = self.ok(host.run())
        self.assertIn(f"https://{DNS}:7443", output)
        self.assertEqual(host.handler(7443), f"http://127.0.0.1:{host.port}")
        self.assertEqual(host.package("tailremote"), ("installed", "2.4.0"))
        for package in ("sway", "swaybg", "foot", "libx264-164", "wl-clipboard"):
            self.assertEqual(host.package(package), ("installed", "1.0"), package)
        self.assertTrue(host.path("state/accounts/tailremote").exists())
        self.assertTrue(host.path("state/running").exists())

        unit = host.path("etc/systemd/system/af-tailremote.service").read_text()
        for line in ("User=tailremote", "Group=tailremote", "NoNewPrivileges=yes", "ProtectHome=yes",
                     f"ExecStart={host.root}/usr/local/bin/af-tailremote-session", "Restart=always",
                     "SuccessExitStatus=143"):
            self.assertIn(line + "\n", unit)
        session = host.path("usr/local/bin/af-tailremote-session")
        self.assertEqual(stat.S_IMODE(session.stat().st_mode), 0o755)
        text = session.read_text()
        self.assertIn('up --port "$AF_TAILREMOTE_PORT" --https-port "$AF_TAILREMOTE_HTTPS_PORT" --no-serve', text)
        self.assertNotIn("--direct", text)
        self.assertEqual(host.path("etc/tailremote/tailremote.env").read_text().splitlines()[-2:],
                         [f"AF_TAILREMOTE_PORT={host.port}", "AF_TAILREMOTE_HTTPS_PORT=7443"])
        self.assertIn("xwayland disable\n", host.path("etc/tailremote/sway.conf").read_text())
        self.assertEqual(stat.S_IMODE(host.path("var/lib/tailremote").stat().st_mode), 0o750)

        self.assertEqual(host.path("etc/tailremote/.af-version").read_text().strip(), "2.4.0")
        self.assertTrue(host.path("install/.tailremote.lock").exists())
        self.assertEqual(host.calls("tailscale", "serve", "--https=7443", "off"), [])
        # The verified package, compositor and terminal go through one APT run.
        deb_runs = [c for c in host.calls("apt-get") if any(a.endswith(".deb") for a in c)]
        self.assertEqual(len(deb_runs), 1)
        self.assertTrue({"sway", "swaybg", "foot"} <= set(deb_runs[0]))

    def test_refuses_before_changing_anything_until_tailscale_can_serve_https(self):
        cases = (
            ("down", None, "Tailscale is not running"),
            ("signed out", {"state": "NeedsLogin"}, "Tailscale is not connected (state: NeedsLogin)"),
            ("no MagicDNS", {"dns": ""}, "no MagicDNS name"),
            ("no certificates", {"certs": ()}, "HTTPS certificates are disabled"),
        )
        for label, tailnet, message in cases:
            with self.subTest(label):
                host = FakeHost(self)
                if tailnet is None:
                    host.path("state/ts-status.json").unlink()
                else:
                    host.tailnet(**tailnet)
                self.failed(host.run(), message)
                self.assert_untouched(host)

        # Without the fake, the installer would find a real Tailscale on PATH and talk to it.
        if shutil.which("tailscale", path="/usr/bin:/bin") is None:
            host = FakeHost(self)
            host.path("bin/tailscale").unlink()
            self.failed(host.run(), "Install the Tailscale app from the Marketplace")
            self.assert_untouched(host)

    def test_refuses_systems_older_than_the_upstream_packages(self):
        for release in ("ID=debian\nVERSION_ID=\"12\"\n", "ID=ubuntu\nVERSION_ID=\"22.04\"\n", "ID=fedora\nVERSION_ID=\"41\"\n"):
            with self.subTest(release.splitlines()[0]):
                host = FakeHost(self)
                host.write("etc/os-release", release)
                self.failed(host.run(), "requires Debian 13+ or Ubuntu 24.04+")
                self.assert_untouched(host)
        host = FakeHost(self)
        host.write("etc/os-release", "ID=ubuntu\nVERSION_ID=\"24.04\"\n")
        host.write("state/arch", "armhf\n")
        self.failed(host.run(), "on amd64 or arm64 (found ubuntu 24.04 armhf)")
        self.ok(FakeHost(self).run())

    def test_tailnet_port_already_serving_something_else_is_refused(self):
        host = FakeHost(self)
        host.write("state/serve.json", json.dumps({
            "TCP": {"7443": {"HTTPS": True}},
            "Web": {f"{DNS}:7443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}},
        }))
        self.failed(host.run(), "already published by tailscale serve (/ -> http://127.0.0.1:3000)")
        self.assert_untouched(host)
        host.write("state/serve.json", json.dumps({"TCP": {"7443": {"TCPForward": "127.0.0.1:22"}}}))
        self.failed(host.run(), "already forwards TCP to 127.0.0.1:22")
        self.ok(host.run(AF_TAILREMOTE_HTTPS_PORT="8443"))
        self.assertEqual(host.handler(8443), f"http://127.0.0.1:{host.port}")
        self.assertEqual(host.serve["TCP"]["7443"], {"TCPForward": "127.0.0.1:22"})

    def test_unreadable_serve_config_is_refused(self):
        host = FakeHost(self)
        host.write("state/serve.json", json.dumps({
            "TCP": {"7443": {"HTTPS": True}},
            "Web": {f"{DNS}:7443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}},
        }))
        host.flag("serve-status-fails")
        self.failed(host.run(), "Could not read what tailscale serve already publishes")
        self.assert_untouched(host)
        self.assertEqual(host.handler(7443), "http://127.0.0.1:3000")

    def test_account_that_something_else_created_is_refused(self):
        host = FakeHost(self)
        host.write("state/accounts/tailremote", "/home/tailremote\n")
        self.failed(host.run(), "already exists with the home /home/tailremote")
        self.assert_untouched(host)
        self.assertTrue(host.path("state/accounts/tailremote").exists())

    def test_loopback_port_in_use_is_refused(self):
        host = FakeHost(self)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            sock.listen()
            self.failed(host.run(AF_TAILREMOTE_PORT=str(sock.getsockname()[1])), "is already in use")
        self.assert_untouched(host)
        self.failed(host.run(AF_TAILREMOTE_PORT="80"), "Invalid TailRemote loopback port")

    def test_download_must_match_the_published_digest(self):
        host = FakeHost(self)
        host.write("state/assets/tailremote_2.4.0_amd64.deb", "Package: tailremote\nVersion: 2.4.0\nArchitecture: amd64\nX: tampered\n")
        self.failed(host.run(), "Refusing unverified download")
        self.assertIsNone(host.package("tailremote"))
        self.assertIsNone(host.package("sway"))
        self.assertEqual(host.serve, {})
        self.assertFalse(host.path("install/.tailremote.lock").exists())

        host = FakeHost(self)
        host.release("2.4.0", digest=False)
        self.failed(host.run(), "publishes no SHA-256 digest for tailremote_2.4.0_amd64.deb")
        self.assertIsNone(host.package("tailremote"))

    def test_releases_before_the_first_debian_package_are_refused(self):
        host = FakeHost(self)
        host.release("2.3.9")
        self.failed(host.run(), "TailRemote 2.3.9 predates the Debian packages")
        self.failed(host.run(AF_TARGET_VERSION="v9.9.9"), "release v9.9.9 was not found")
        self.failed(host.run(AF_TARGET_VERSION="latest"), "Invalid TailRemote target version")
        self.assertIsNone(host.package("tailremote"))

    def test_host_that_never_answers_is_rolled_back_without_publishing(self):
        host = FakeHost(self)
        host.write("home/tailremote/keep", "")
        host.flag("start-fails")
        self.failed(host.run(), "TailRemote did not answer")
        self.assertTrue(host.path("home/tailremote/keep").exists())
        self.assertEqual(host.serve, {})
        self.assertEqual(host.calls("tailscale", "serve", "--bg"), [])
        for package in ("tailremote", "sway", "swaybg", "foot"):
            self.assertNotEqual((host.package(package) or ("none",))[0], "installed", package)
        for path in ("etc/systemd/system/af-tailremote.service", "usr/local/bin/af-tailremote-session",
                     "etc/tailremote/.af-version", "install/.tailremote.lock"):
            self.assertFalse(host.path(path).exists(), path)
        self.assertEqual(list(host.path("var/backups/tx").iterdir()), [])
        self.assertFalse(host.path("state/accounts/tailremote").exists())
        self.assertFalse(host.path("var/lib/tailremote").exists())

    def test_failed_publish_removes_the_handler_it_created(self):
        for flag, message in (("serve-fails", "tailscale serve could not publish port 7443"),
                              ("serve-wrong-target", f"does not route https://{DNS}:7443")):
            with self.subTest(flag):
                host = FakeHost(self)
                host.flag(flag)
                self.failed(host.run(), message)
                self.assertIsNone(host.handler(7443))
                self.assertEqual(len(host.calls("tailscale", "serve", "--https=7443", "off")), 1)
                self.assertNotEqual((host.package("tailremote") or ("none",))[0], "installed")
                self.assertFalse(host.path("install/.tailremote.lock").exists())

    def test_update_keeps_ports_and_handler_and_never_downgrades(self):
        host = self.installed(AF_TAILREMOTE_HTTPS_PORT="8443")
        port = host.port
        host.release("2.5.0")
        self.ok(host.run("update", AF_TAILREMOTE_PORT=""))
        self.assertEqual(host.package("tailremote"), ("installed", "2.5.0"))
        self.assertEqual(host.path("etc/tailremote/.af-version").read_text().strip(), "2.5.0")
        self.assertIn(f"AF_TAILREMOTE_PORT={port}\n", host.path("etc/tailremote/tailremote.env").read_text())
        self.assertEqual(host.handler(8443), f"http://127.0.0.1:{port}")
        self.assertEqual(host.calls("tailscale", "serve", "--bg"), [])
        self.assertTrue(host.path("state/running").exists())

        host.release("2.4.0")
        self.failed(host.run("update", AF_TAILREMOTE_PORT=""), "Refusing to downgrade TailRemote from 2.5.0 to 2.4.0")
        self.failed(host.run("update", AF_TAILREMOTE_PORT="", AF_TARGET_VERSION="2.4.0"), "Refusing to downgrade")
        self.assertEqual(host.package("tailremote"), ("installed", "2.5.0"))
        self.assertTrue(host.path("state/running").exists())

        host.release("2.5.0")
        self.ok(host.run("reinstall", AF_TAILREMOTE_PORT=""))
        deb_run = next(c for c in host.calls("apt-get") if any(a.endswith(".deb") for a in c))
        self.assertIn("--reinstall", deb_run)

    def test_update_as_root_never_follows_a_link_from_the_desktop_home(self):
        host = self.installed()
        target = host.path("etc/somewhere")
        target.mkdir(mode=0o755)
        home = host.path("var/lib/tailremote")
        for folder in (".config", ".local"):
            shutil.rmtree(home / folder, ignore_errors=True)
            (home / folder).symlink_to(target)
        self.ok(host.run("update"))
        self.assertEqual(stat.S_IMODE(target.stat().st_mode), 0o755)
        self.assertEqual(list(target.iterdir()), [])
        # Ownership options are dropped by the fake, so check that root never names a path in the home.
        self.assertEqual([c for name in ("install", "chown") for c in host.calls(name)
                          if any(word.startswith(f"{home}/") for word in c)], [])

    def test_changing_ports_moves_the_tailnet_handler(self):
        host = self.installed()
        old_port = host.port
        self.ok(host.run(AF_TAILREMOTE_PORT=str(old_port), AF_TAILREMOTE_HTTPS_PORT="8443"))
        self.assertEqual(host.handler(8443), f"http://127.0.0.1:{old_port}")
        self.assertIsNone(host.handler(7443))

        new_port = free_port()
        self.ok(host.run(AF_TAILREMOTE_PORT=str(new_port)))
        self.assertEqual(host.handler(8443), f"http://127.0.0.1:{new_port}")
        self.assertIn(f"AF_TAILREMOTE_PORT={new_port}\n", host.path("etc/tailremote/tailremote.env").read_text())

        # A failed move puts the previous handler back.
        host.flag("start-fails")
        self.failed(host.run(AF_TAILREMOTE_PORT=str(free_port())), "TailRemote did not answer")
        self.assertEqual(host.handler(8443), f"http://127.0.0.1:{new_port}")
        host.flag("start-fails", False)
        failing_port = free_port()
        host.write("state/serve-fails", f"http://127.0.0.1:{failing_port}")
        self.failed(host.run(AF_TAILREMOTE_PORT=str(failing_port)), "could not publish")
        self.assertEqual(host.handler(8443), f"http://127.0.0.1:{new_port}")
        self.assertIn(f"AF_TAILREMOTE_PORT={new_port}\n", host.path("etc/tailremote/tailremote.env").read_text())

    def test_failed_commit_keeps_the_handler_on_the_previous_port(self):
        host = self.installed()
        lock = host.path("install/.tailremote.lock")
        lock.unlink()
        lock.mkdir()
        self.failed(host.run(AF_TAILREMOTE_HTTPS_PORT="8443"), "unsafe installation lock path")
        self.assertEqual(host.handler(7443), f"http://127.0.0.1:{host.port}")
        self.assertIsNone(host.handler(8443))
        self.assertIn("AF_TAILREMOTE_HTTPS_PORT=7443\n", host.path("etc/tailremote/tailremote.env").read_text())

    def test_removal_keeps_the_desktop_home_until_asked(self):
        host = self.installed()
        host.write("var/lib/tailremote/.config/tailremote/settings.json", "{}")
        self.ok(host.run("remove"))
        self.assertIsNone(host.handler(7443))
        self.assertEqual(host.package("tailremote"), ("config-files", "2.4.0"))
        self.assertEqual(host.package("sway"), ("installed", "1.0"))
        self.assertTrue(host.path("state/accounts/tailremote").exists())
        self.assertTrue(host.path("var/lib/tailremote/.config/tailremote/settings.json").exists())
        self.assertTrue(host.path("etc/tailremote/tailremote.env").exists())
        for path in ("etc/systemd/system/af-tailremote.service", "usr/local/bin/af-tailremote-session",
                     "etc/tailremote/.af-version", "install/.tailremote.lock"):
            self.assertFalse(host.path(path).exists(), path)
        self.assertFalse(host.path("state/running").exists())

        self.ok(host.run())
        host.write("home/tailremote/keep", "")
        self.ok(host.run("remove", DELETE_DATA="true"))
        self.assertTrue(host.path("home/tailremote/keep").exists())
        self.assertIsNone(host.package("tailremote"))
        self.assertFalse(host.path("state/accounts/tailremote").exists())
        for path in ("var/lib/tailremote", "etc/tailremote"):
            self.assertFalse(host.path(path).exists(), path)

    def test_removal_leaves_another_services_handler_alone(self):
        host = self.installed()
        host.write("state/serve.json", json.dumps({
            "TCP": {"7443": {"HTTPS": True}},
            "Web": {f"{DNS}:7443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}},
        }))
        self.ok(host.run("remove"))
        self.assertEqual(host.handler(7443), "http://127.0.0.1:3000")
        self.assertEqual(host.calls("tailscale", "serve", "--https=7443", "off"), [])

    def test_removal_without_tailscale_running_says_how_to_unpublish(self):
        host = self.installed(AF_TAILREMOTE_HTTPS_PORT="8443")
        host.flag("serve-status-fails")
        output = self.ok(host.run("remove"))
        self.assertIn("tailscale serve --https=8443 off", output)
        self.assertEqual(host.calls("tailscale", "serve", "--https=8443", "off"), [])
        self.assertFalse(host.path("install/.tailremote.lock").exists())

    def test_removal_ends_what_the_desktop_left_running(self):
        for delete_data in ("false", "true"):
            with self.subTest(delete_data=delete_data):
                host = self.installed()
                host.flag("leftover")
                self.ok(host.run("remove", DELETE_DATA=delete_data))
                self.assertFalse(host.path("state/leftover").exists())
                self.assertEqual(host.calls("loginctl"), [["loginctl", "disable-linger", "tailremote"]])
                calls = host.calls()
                self.assertLess(calls.index(["systemctl", "stop", "--", "af-tailremote.service"]),
                                calls.index(["loginctl", "disable-linger", "tailremote"]))
                self.assertLess(calls.index(["systemctl", "stop", "user-997.slice"]),
                                calls.index(["pkill", "-KILL", "-U", "997"]))
                if delete_data == "true":
                    self.assertLess(calls.index(["pkill", "-KILL", "-U", "997"]), calls.index(["userdel", "tailremote"]))

    def test_session_starts_the_host_once_sway_is_up_and_stops_both_together(self):
        host = self.installed()
        runtime = host.path("run/af-tailremote")
        runtime.mkdir(parents=True)
        (runtime / "wayland-0").write_text("stale")
        (runtime / "sway-ipc.1.1.sock").write_text("stale")
        log = host.path("session.log")
        host.write("usr/bin/sway", f"""#!/usr/bin/python3 -IS
import os, signal, socket, sys, time
run = os.environ["XDG_RUNTIME_DIR"]
with open({str(log)!r}, "a") as f:
    f.write("sway %s backend=%s renderer=%s\\n" % (" ".join(sys.argv[1:]), os.environ["WLR_BACKENDS"], os.environ["WLR_RENDERER"]))
time.sleep(0.3)
sockets = []
for name in ("wayland-1", "sway-ipc.%d.%d.sock" % (os.getuid(), os.getpid())):
    s = socket.socket(socket.AF_UNIX)
    s.bind(os.path.join(run, name))
    sockets.append(s)
open(os.path.join(run, "wayland-1.lock"), "w").close()
def stop(*_):
    with open({str(log)!r}, "a") as f:
        f.write("sway stopped\\n")
    sys.exit(0)
signal.signal(signal.SIGTERM, stop)
while True:
    time.sleep(1)
""")
        host.write("usr/bin/tailremote", f"""#!/bin/sh
echo "host $WAYLAND_DISPLAY ${{SWAYSOCK##*/}} $*" >> {log}
exit 3
""")
        for binary in ("usr/bin/sway", "usr/bin/tailremote"):
            host.path(binary).chmod(0o755)
        home = host.path("var/lib/tailremote")
        env = {"PATH": "/usr/bin:/bin", "XDG_RUNTIME_DIR": str(runtime),
               "XDG_CONFIG_HOME": str(home / ".config"), "XDG_STATE_HOME": str(home / ".local/state"),
               "AF_TAILREMOTE_PORT": str(host.port), "AF_TAILREMOTE_HTTPS_PORT": "7443"}
        started = time.monotonic()
        result = subprocess.run([str(host.path("usr/local/bin/af-tailremote-session"))], env=env,
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
        self.assertTrue((home / ".config/sway/config.d").is_dir())
        self.assertTrue((home / ".local/state").is_dir())
        # Off until someone turns it on, and then left alone.
        settings = home / ".config/tailremote/settings.json"
        self.assertEqual(json.loads(settings.read_text()), {"directNetwork": {"enabled": False}})
        settings.write_text('{"directNetwork":{"enabled":true}}')
        self.assertLess(time.monotonic() - started, 15)
        lines = log.read_text().splitlines()
        self.assertEqual(lines[0], f"sway -c {host.root}/etc/tailremote/sway.conf backend=headless renderer=pixman")
        self.assertRegex(lines[1], r"^host wayland-1 sway-ipc\.\d+\.\d+\.sock "
                                   rf"up --port {host.port} --https-port 7443 --no-serve$")
        self.assertEqual(lines[2:], ["sway stopped"])
        self.assertFalse((runtime / "wayland-0").exists())
        self.assertFalse((runtime / "sway-ipc.1.1.sock").exists())

        # The host can listen only on its own port, so its Direct Network switch opens nothing.
        # A stop from systemd ends both processes. The unit counts this exit code as success.
        log.unlink()
        host.write("usr/bin/tailremote", f"""#!/usr/bin/python3 -IS
import socket, time
def listen(address):
    with socket.socket() as sock:
        try:
            sock.bind(address)
            return "open"
        except PermissionError:
            return "refused"
own, other = listen(("127.0.0.1", {host.port})), listen(("0.0.0.0", {free_port()}))
with open({str(log)!r}, "a") as f:
    f.write("own port %s, other port %s\\n" % (own, other))
time.sleep(60)
""")
        session = subprocess.Popen([str(host.path("usr/local/bin/af-tailremote-session"))], env=env)
        self.addCleanup(session.kill)
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline and not (log.exists() and "own port" in log.read_text()):
            time.sleep(0.05)
        session.terminate()
        self.assertEqual(session.wait(timeout=15), 143)
        other = "refused" if landlock_limits_ports() else "open"
        self.assertEqual(log.read_text().splitlines()[1:], [f"own port open, other port {other}", "sway stopped"])
        self.assertEqual(settings.read_text(), '{"directNetwork":{"enabled":true}}')

        host.write("usr/bin/sway", "#!/bin/sh\nexit 1\n")
        result = subprocess.run([str(host.path("usr/local/bin/af-tailremote-session"))], env=env,
                                capture_output=True, text=True, timeout=30)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("sway exited during startup", result.stderr)


if __name__ == "__main__":
    unittest.main()
