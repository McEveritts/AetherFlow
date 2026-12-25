"""Exercise VPN installers with isolated files and fake host commands."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import (  # noqa: E402
    installer_common_functions as common_functions,
    replace_paths_once,
    shell_mock,
)

# Commands with generated keys or file contents to check. Everything else is in SHELL_MOCK.
MOCK = r"""#!/usr/bin/python3 -IS
import base64,hashlib,json,os
from pathlib import Path
import sys
root=Path(os.environ['TEST_ROOT'])
name=Path(sys.argv[0]).name
args=sys.argv[1:]
failure=os.environ.get('TEST_FAILURE','')
with (root/'commands').open('a') as log:
    log.write(json.dumps([name]+args)+'\n')
if name=='wg':
    if args==['genkey']:
        counter=root/'key-count'
        value=int(counter.read_text())+1 if counter.exists() else 1
        counter.write_text(str(value))
        print(base64.b64encode(bytes([value])*32).decode())
    elif args==['pubkey']:
        private=sys.stdin.read()
        print(base64.b64encode(hashlib.sha256(private.encode()).digest()).decode())
    elif args==['show','wg0','public-key']:
        if failure=='wgshow':sys.exit(1)
        print('synthetic-public-key')
    else:raise RuntimeError(args)
elif name=='curl':
    if '-o' in args:
        target = Path(args[args.index('-o')+1])
        target.write_text('synthetic-repository-key')
        Path(str(target) + '.sha256').write_text(hashlib.sha256(target.read_bytes()).hexdigest() + '\n')
    else:print('192.0.2.25')
elif name=='tailscale':
    if args==['set','--auto-update=false']:
        pass
    elif args[0]!='login':raise RuntimeError(args)
    else:
        arg=next(arg for arg in args if arg.startswith('--auth-key='))
        assert arg.startswith('--auth-key=file:'), 'key leaked in process arguments'
        path=Path(arg.removeprefix('--auth-key=file:'))
        key=path.read_text()
        assert path.stat().st_mode & 0o777 == 0o600
        assert 'AF_TAILSCALE_AUTHKEY' not in os.environ
        assert 'TAILSCALE_AUTHKEY' not in os.environ
        if failure=='enrollment':
            print('upstream error with sensitive key '+key,file=sys.stderr)
            sys.exit(1)
else:raise RuntimeError(name)
"""

# One tailscale install takes and releases the log lock about 25 times.
SHELL_MOCK = shell_mock(r"""
name=${0##*/}
CALL_LOG=$TEST_ROOT/commands
log_call "$name" "$@"
unexpected() { echo "unexpected $name call: $*" >&2; exit 1; }
case $name in
    apt-get | flock) ;;
    dpkg-query) exit 1 ;;
    hostname) echo 192.0.2.25 ;;
    sysctl) [ "${TEST_FAILURE:-}" != forwarding ] ;;
    ip)
        case "$*" in
            'route show default'*) echo 'default via 192.0.2.1 dev eth0' ;;
            '-o link show dev wg0')
                [ "${TEST_FAILURE:-}" = linkdown ] && up= || up=,UP,LOWER_UP
                echo "4: wg0: <POINTOPOINT,NOARP$up> mtu 1420" ;;
            *) unexpected "$@" ;;
        esac ;;
    systemctl)
        for unit; do :; done
        active=$TEST_ROOT/active-${unit%.service}
        case $1 in
            start | enable) [ "${TEST_FAILURE:-}" != "$1" ] || exit 1 ;;
            restart) echo 'Installer must preserve live sessions with start' >&2; exit 1 ;;
        esac
        case $1 in
            start) : > "$active" ;;
            stop) /usr/bin/rm -f -- "$active" ;;
            is-active) [ -e "$active" ] && [ "${TEST_FAILURE:-}" != inactive ] || exit 3 ;;
            show)
                state=inactive pid=0
                [ ! -e "$active" ] || state=active pid=1
                printf 'LoadState=loaded\nActiveState=%s\nMainPID=%s\nUnitFileState=enabled\n' "$state" "$pid" ;;
        esac ;;
    *) unexpected "$@" ;;
esac
""")


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Linux Bash is required")
class NetworkInstallerTests(unittest.TestCase):
    def setUp(self):
        # Exercise the real staging checks on a disk-backed fixture filesystem.
        self.temp = tempfile.TemporaryDirectory(prefix="af-vpn-install-", dir="/var/tmp")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for name in ("bin", "opt/AetherFlow/packages", "etc/apt/sources.list.d", "run", "var/log/aetherflow", "install", "tmp"):
            (self.root / name).mkdir(parents=True, exist_ok=True)
        (self.root / "etc/os-release").write_text("ID=debian\nVERSION_CODENAME=bookworm\n")
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(r'''
require_root() { :; }
log_info() { printf '%s\n' "$*"; }
log_error() { printf '%s\n' "$*" >&2; }
log_warn() { printf '%s\n' "$*" >&2; }
report_progress() { printf '[PROGRESS:%s] %s\n' "$1" "$2"; }
write_lock() { touch "$TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; }
lock_path() { printf '%s/install/.%s.lock\n' "$TEST_ROOT" "$1"; }
print_warn() { printf '%s\n' "$*" >&2; }
print_error() { printf '%s\n' "$*" >&2; }
''' + self.rewrite(common_functions(
            "write_app_version", "set_config_value", "safe_config_python", "validate_config_paths",
            "af_adguard_dns_ready_for_vpn", "af_wireguard_server_ipv4", "af_sync_wireguard_client_dns",
            "af_adguard_ensure_bind_host", "af_tailscale_ipv4", "af_adguard_log_tailscale_dns_note",
        )))
        for source, commands in (
            (MOCK, ("wg", "curl", "tailscale")),
            (SHELL_MOCK, ("apt-get", "dpkg-query", "flock", "ip", "hostname", "sysctl", "systemctl")),
        ):
            for command in commands:
                path = self.root / "bin" / command
                path.write_text(source)
                path.chmod(0o700)
        self.env = {**os.environ, "PATH": f"{self.root}/bin:{os.environ['PATH']}", "TEST_ROOT": str(self.root),
                    "AF_TRUSTED_KEY_SHA256": hashlib.sha256(b"synthetic-repository-key").hexdigest()}

    def rewrite(self, source):
        prefixes = ("/opt/", "/var/", "/etc/", "/run/", "/usr/bin/", "/usr/sbin/", "/usr/share/", "/tmp/")
        rewritten = replace_paths_once(source, [(prefix, str(self.root) + prefix) for prefix in prefixes])
        return rewritten.replace(" /install", " " + str(self.root) + "/install")

    def run_installer(self, provider="wireguard", **environment):
        source = self.rewrite((ROOT / f"packages/package/install/installpackage-{provider}").read_text())
        path = self.root / f"install-{provider}.sh"
        path.write_text(source)
        return subprocess.run(["bash", str(path)], env={**self.env, **environment},
                              capture_output=True, text=True, timeout=120)

    def install(self, provider="wireguard", **environment):
        result = self.run_installer(provider, **environment)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def marker(self, provider):
        return self.root / f"install/.{provider}.lock"

    def test_symlinked_identity_and_lock_do_not_touch_their_targets(self):
        directory = self.root / "etc/wireguard"
        directory.mkdir()
        outside = self.root / "outside"
        outside.write_text("protected")
        for name in ("server_private.key", ".aetherflow-network.lock"):
            with self.subTest(name=name):
                link = directory / name
                link.unlink(missing_ok=True)
                link.symlink_to(outside)
                result = self.run_installer()
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(outside.read_text(), "protected")
                link.unlink()
        self.assertFalse(self.marker("wireguard").exists())


    def test_tailscale_failure_propagation_and_private_auth_key_cleanup(self):
        for failure in ("forwarding", "start", "inactive", "enrollment"):
            with self.subTest(failure=failure):
                result = self.run_installer("tailscale", TEST_FAILURE=failure,
                                            AF_TAILSCALE_AUTHKEY="tskey-auth-isolated-test-value")
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.marker("tailscale").exists())
                self.assertFalse(list((self.root / "run").glob("aetherflow-tailscale-auth.*")))
                self.assertNotIn("tskey-auth-isolated-test-value", result.stdout + result.stderr)
                log = self.root / "var/log/aetherflow/install-tailscale.log"
                self.assertNotIn("tskey-auth-isolated-test-value", log.read_text())
        self.install("tailscale", AF_TAILSCALE_AUTHKEY="tskey-auth-isolated-test-value")
        self.assertFalse(list((self.root / "run").glob("aetherflow-tailscale-auth.*")))
        self.assertNotIn("tskey-auth-isolated-test-value", (self.root / "commands").read_text())


if __name__ == "__main__":
    unittest.main()
