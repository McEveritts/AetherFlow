#!/usr/bin/env python3
"""Focused OCI whiteout, hostile-layer rejection, setuid stripping, and tarball cross-check tests for Kiwix."""
import io
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source

_REWRITE_PREFIXES = (
    "/usr/local", "/opt", "/var", "/etc", "/mnt", "/install", "/run", "/home", "/root",
)
_REWRITE_PATTERN = re.compile(
    r"(?<![\w/.-])(" + "|".join(re.escape(p) for p in _REWRITE_PREFIXES) + r")(?=/|[^\w.-]|$)"
)
_COMMON_HELPERS_CACHE = None
_INSTALL_SOURCE_CACHE = None


def _get_common_helpers_raw():
    global _COMMON_HELPERS_CACHE
    if _COMMON_HELPERS_CACHE is None:
        source = read_common_sh_source()
        names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        _COMMON_HELPERS_CACHE = common_functions(*(n for n in names if n != "seed_jellyfin_master_user"))
    return _COMMON_HELPERS_CACHE


def _get_install_source():
    global _INSTALL_SOURCE_CACHE
    if _INSTALL_SOURCE_CACHE is None:
        _INSTALL_SOURCE_CACHE = (ROOT / "packages/package/install/installpackage-kiwix").read_text()
    return _INSTALL_SOURCE_CACHE


MOCK_HOST_CMD = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

DEFAULT_ROOT = '__TEST_ROOT__'
root = Path(os.environ.get('TEST_ROOT') or DEFAULT_ROOT)
env_file = root / '.af-test-env.json'
snap = json.loads(env_file.read_text()) if env_file.exists() else {}


def cfg(key, default=''):
    return os.environ.get(key, snap.get(key, default))


command = Path(sys.argv[0]).name
args = sys.argv[1:]
version = cfg('TEST_VERSION', '3.8.2')
arch = cfg('TEST_ARCH', 'amd64')
md5_mode = cfg('TEST_MD5_MODE', 'valid')             # valid | mismatch | missing
tarball_mode = cfg('TEST_TARBALL_MODE', 'match')     # match | mismatch | missing-binary | download-fail

if command == 'curl' and '-K' in args and '-' in args:
    sys.stdin.read()

if command in ('apt-get', 'chown', 'useradd', 'usermod', 'userdel', 'groupdel', 'sleep'):
    if command == 'useradd':
        (root / 'users' / args[-1]).parent.mkdir(parents=True, exist_ok=True)
        (root / 'users' / args[-1]).touch()
    elif command == 'userdel':
        (root / 'users' / args[-1]).unlink(missing_ok=True)
elif command == 'id':
    user = args[-1] if args else ''
    if (root / 'users' / user).exists():
        print('999')
        sys.exit(0)
    sys.exit(1)
elif command == 'getent':
    if len(args) >= 2 and args[0] in ('passwd', 'group'):
        if (root / 'users' / args[1]).exists():
            print(f'{args[1]}:x:999:999::/var/lib/kiwix:/usr/sbin/nologin')
            sys.exit(0)
        sys.exit(2)
    sys.exit(2)
elif command == 'dpkg':
    if '--compare-versions' in args:
        if os.path.exists('/usr/bin/dpkg'):
            sys.exit(subprocess.run(['/usr/bin/dpkg', *args]).returncode)
        sys.path.insert(0, '__TESTS_DIR__')
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    elif '--print-architecture' in args:
        print(arch)
elif command == 'mountpoint':
    sys.exit(32)
elif command == 'install':
    cleaned = []
    i = 0
    while i < len(args):
        if args[i] in ('-o', '-g'):
            i += 2
        else:
            cleaned.append(args[i])
            i += 1
    os.execv('/usr/bin/install', ['/usr/bin/install', *cleaned])
elif command == 'systemctl':
    state_dir = root / 'systemd-state'
    state_dir.mkdir(parents=True, exist_ok=True)
    sub = args[0] if args else ''
    unit_args = [a for a in args[1:] if not a.startswith('-')]
    unit = unit_args[0] if unit_args else ''
    unit_key = unit[:-8] if unit.endswith('.service') else unit
    active_file = state_dir / f'{unit_key}.active'
    enabled_file = state_dir / f'{unit_key}.enabled'
    if sub == 'daemon-reload':
        pass
    elif sub == 'is-active':
        up = active_file.exists()
        if '--quiet' not in args:
            print('active' if up else 'inactive')
        sys.exit(0 if up else 3)
    elif sub == 'is-enabled':
        en = enabled_file.exists()
        if '--quiet' not in args:
            print('enabled' if en else 'disabled')
        sys.exit(0 if en else 1)
    elif sub == 'show':
        up = active_file.exists()
        en = enabled_file.exists()
        print(f"LoadState=loaded\nActiveState={'active' if up else 'inactive'}\nMainPID={4321 if up else 0}\nUnitFileState={'enabled' if en else 'disabled'}")
    elif sub == 'enable':
        enabled_file.touch()
        if '--now' in args:
            active_file.touch()
    elif sub == 'disable':
        enabled_file.unlink(missing_ok=True)
    elif sub in ('start', 'restart'):
        active_file.touch()
    elif sub == 'stop':
        active_file.unlink(missing_ok=True)
    elif sub == 'reset-failed':
        pass
elif command == 'curl':
    target = None
    for opt in ('-o', '--output'):
        if opt in args:
            target = args[args.index(opt) + 1]
    url = next((a for a in args if a.startswith('http://') or a.startswith('https://')), '')

    def emit_bytes(data):
        if target and target != '/dev/null':
            Path(target).parent.mkdir(parents=True, exist_ok=True)
            Path(target).write_bytes(data)
        elif target != '/dev/null':
            try:
                sys.stdout.buffer.write(data)
                sys.stdout.buffer.flush()
            except BrokenPipeError:
                sys.exit(141)

    if url.startswith(('http://127.0.0.1:', 'http://[::1]:', 'http://127.0.0.2:')):
        emit_bytes(b'<?xml version="1.0" encoding="UTF-8"?><feed><title>OPDS Catalog Root</title></feed>\n')
        sys.exit(0)

    if 'github.com/kiwix/kiwix-tools/releases/latest' in url:
        if '-w' in args and '%{url_effective}' in args:
            print(f'https://github.com/kiwix/kiwix-tools/releases/tag/{version}')
            sys.exit(0)
        emit_bytes(json.dumps({'tag_name': version, 'assets': []}).encode())
        sys.exit(0)
    if 'api.github.com/repos/kiwix/kiwix-tools/releases/latest' in url:
        emit_bytes(json.dumps({'tag_name': version, 'assets': []}).encode())
        sys.exit(0)

    if url.startswith('https://download.kiwix.org/release/kiwix-tools/'):
        tar_bytes = (root / 'release.tar.gz').read_bytes()
        tar_md5 = hashlib.md5(tar_bytes).hexdigest()
        bare = url.split('?', 1)[0]
        if bare.endswith('.sha256'):
            sys.exit(22)
        if bare.endswith('.md5'):
            if md5_mode == 'missing':
                sys.exit(22)
            digest = '0' * 32 if md5_mode == 'mismatch' else tar_md5
            name = bare.rsplit('/', 1)[-1][:-len('.md5')]
            emit_bytes(f'{digest}  {name}\n'.encode())
            sys.exit(0)
        if bare.endswith('.tar.gz'):
            if tarball_mode == 'download-fail':
                sys.exit(22)
            emit_bytes(tar_bytes)
            sys.exit(0)
        sys.exit(22)

    if url.startswith('https://ghcr.io/token'):
        emit_bytes(json.dumps({'token': 'fixture-oci-token'}).encode())
        sys.exit(0)
    if url.startswith('https://ghcr.io/v2/kiwix/kiwix-tools/'):
        resource = url.removeprefix('https://ghcr.io/v2/kiwix/kiwix-tools/')

        layer_files = sorted((root / 'oci-layers').glob('*.tar.gz'))
        layer_entries = []
        layer_blobs = {}
        for lf in layer_files:
            lb = lf.read_bytes()
            digest = 'sha256:' + hashlib.sha256(lb).hexdigest()
            layer_entries.append({'digest': digest, 'size': len(lb)})
            layer_blobs['blobs/' + digest] = lb

        host_oci_arch, host_oci_variant = {
            'amd64': ('amd64', ''),
            'arm64': ('arm64', ''),
            'armhf': ('arm', 'v6'),
        }.get(arch, ('amd64', ''))

        cfg_doc = {'os': 'linux', 'architecture': host_oci_arch, 'config': {}}
        if host_oci_variant:
            cfg_doc['variant'] = host_oci_variant

        cfg_bytes = json.dumps(cfg_doc).encode()
        cfg_digest = 'sha256:' + hashlib.sha256(cfg_bytes).hexdigest()
        manifest_bytes = json.dumps({
            'schemaVersion': 2,
            'config': {'digest': cfg_digest, 'size': len(cfg_bytes)},
            'layers': layer_entries,
        }).encode()
        manifest_digest = 'sha256:' + hashlib.sha256(manifest_bytes).hexdigest()

        other_digest = 'sha256:' + ('a' * 64)
        manifests = []
        for plat_arch, plat_var in (('amd64', ''), ('arm64', ''), ('arm', 'v7'), ('arm', 'v6'), ('386', '')):
            is_host = (plat_arch == host_oci_arch and plat_var == host_oci_variant)
            plat = {'os': 'linux', 'architecture': plat_arch}
            if plat_var:
                plat['variant'] = plat_var
            manifests.append({
                'digest': manifest_digest if is_host else other_digest,
                'size': len(manifest_bytes) if is_host else 600,
                'platform': plat,
            })

        index_bytes = json.dumps({
            'schemaVersion': 2,
            'manifests': manifests,
        }).encode()

        if resource == f'manifests/{version}':
            emit_bytes(index_bytes)
            sys.exit(0)
        if resource == f'manifests/{manifest_digest}':
            emit_bytes(manifest_bytes)
            sys.exit(0)
        if resource == f'blobs/{cfg_digest}':
            emit_bytes(cfg_bytes)
            sys.exit(0)
        if resource in layer_blobs:
            emit_bytes(layer_blobs[resource])
            sys.exit(0)
        sys.exit(22)

    sys.exit(22)
'''


class KiwixFixture:
    """Isolated disposable root with rebased installpackage-kiwix and mocked host commands."""

    def __init__(
        self,
        version="3.8.2",
        arch="amd64",
        md5_mode="valid",
        tarball_mode="match",
    ):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-kiwix-test-", dir="/var/tmp")
        self.root = Path(self.tmp.name)
        self.version = version
        self.arch = arch
        self.md5_mode = md5_mode
        self.tarball_mode = tarball_mode

        for rel in (
            "opt/AetherFlow/packages",
            "opt",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/lib",
            "var/backups",
            "var/tmp",
            "install",
            "mock-bin",
            "users",
            "systemd-state",
            "oci-layers",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        self._write_env_snap()
        self._install_mock_commands()
        self._stage_common_and_scripts()
        self.build_artifacts(version, arch)

    def _write_env_snap(self):
        (self.root / ".af-test-env.json").write_text(json.dumps({
            "TEST_ROOT": str(self.root),
            "TEST_VERSION": self.version,
            "TEST_ARCH": self.arch,
            "TEST_MD5_MODE": self.md5_mode,
            "TEST_TARBALL_MODE": self.tarball_mode,
        }))

    def _install_mock_commands(self):
        host_cmd = (
            MOCK_HOST_CMD
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__TESTS_DIR__", str(ROOT / "tests"))
        )
        host_bin = self.root / "host-command"
        host_bin.write_text(host_cmd)
        host_bin.chmod(0o755)
        for name in (
            "apt-get", "dpkg", "systemctl", "id", "getent", "chown",
            "useradd", "usermod", "userdel", "groupdel", "curl",
            "install", "sleep", "mountpoint",
        ):
            dst = self.root / "mock-bin" / name
            shutil.copyfile(host_bin, dst)
            dst.chmod(0o755)

        py_shim = self.root / "mock-bin" / "python3"
        py_shim.write_text(f'#!/bin/sh\nexec "{sys.executable}" "$@"\n')
        py_shim.chmod(0o755)

    def rewrite(self, text):
        root_str = str(self.root)
        return _REWRITE_PATTERN.sub(lambda m: root_str + m.group(0), text)

    def _stage_common_and_scripts(self):
        helpers = self.rewrite(_get_common_helpers_raw())
        overrides = f'''
set -euo pipefail
umask 077
LOCK_DIR="{self.root}/install"
AF_TEST_DISABLE_DETACHED_HELPERS=1
AF_CERTBOT_SYNC_BIN="{self.root}/usr/local/bin/af-certbot-sync"
export LOCK_DIR AF_TEST_DISABLE_DETACHED_HELPERS AF_CERTBOT_SYNC_BIN
require_root() {{ :; }}
load_master_credentials() {{ :; }}
'''
        (self.root / "opt/AetherFlow/packages/common.sh").write_text(helpers + overrides)

        dst = self.root / "opt/AetherFlow/packages/package/install/installpackage-kiwix"
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(self.rewrite(_get_install_source()))
        dst.chmod(0o755)

    def _binary_payloads(self, version, tag=""):
        suffix = f" {tag}" if tag else ""
        return {
            bin_name: f"#!/bin/sh\necho '{bin_name} {version}{suffix}'\n".encode()
            for bin_name in ("kiwix-serve", "kiwix-manage", "kiwix-search")
        }

    def build_release_tarball(self, version, arch=None, payloads=None, omit=()):
        arch = arch or self.arch
        kiwix_arch = {"amd64": "x86_64", "arm64": "aarch64", "armhf": "armv6"}[arch]
        prefix = f"kiwix-tools_linux-{kiwix_arch}-{version}"
        tar_path = self.root / "release.tar.gz"
        bins = dict(payloads or self._binary_payloads(version))
        if self.tarball_mode == "mismatch":
            bins["kiwix-serve"] = f"#!/bin/sh\necho 'tampered-tarball {version}'\n".encode()
        if self.tarball_mode == "missing-binary":
            omit = tuple(omit) + ("kiwix-search",)
        with tarfile.open(tar_path, "w:gz") as tf:
            for bin_name, payload in bins.items():
                if bin_name in omit:
                    continue
                info = tarfile.TarInfo(f"{prefix}/{bin_name}")
                info.size = len(payload)
                info.mode = 0o755
                tf.addfile(info, io.BytesIO(payload))

    def set_oci_layers(self, layer_specs):
        """Write ordered OCI layer tar.gz files from a list of builder callbacks(tf)."""
        layers_dir = self.root / "oci-layers"
        for old in layers_dir.glob("*.tar.gz"):
            old.unlink()
        for idx, builder in enumerate(layer_specs):
            layer_path = layers_dir / f"{idx:02d}-layer.tar.gz"
            with tarfile.open(layer_path, "w:gz") as tf:
                builder(tf)

    def build_oci_layers(self, version, payloads=None, mode=0o755):
        bins = payloads or self._binary_payloads(version)

        def base_layer(tf):
            for d in ("usr", "usr/local", "usr/local/bin"):
                di = tarfile.TarInfo(d)
                di.type = tarfile.DIRTYPE
                di.mode = 0o755
                tf.addfile(di)
            # Unrelated symlink in Alpine base layer must be safely ignored
            sym = tarfile.TarInfo("bin/sh")
            sym.type = tarfile.SYMTYPE
            sym.linkname = "busybox"
            tf.addfile(sym)

        def app_layer(tf):
            for bin_name, payload in bins.items():
                info = tarfile.TarInfo(f"usr/local/bin/{bin_name}")
                info.size = len(payload)
                info.mode = mode
                tf.addfile(info, io.BytesIO(payload))

        self.set_oci_layers([base_layer, app_layer])

    def build_artifacts(self, version, arch=None):
        payloads = self._binary_payloads(version)
        self.build_release_tarball(version, arch or self.arch, payloads=payloads)
        self.build_oci_layers(version, payloads=payloads)

    def run_install(self, extra_env=None):
        self._write_env_snap()
        env = {
            "PATH": f"{self.root / 'mock-bin'}:/usr/bin:/bin",
            "HOME": str(self.root),
            "TEST_ROOT": str(self.root),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
            "AF_READINESS_ATTEMPTS": "2",
        }
        if extra_env:
            env.update(extra_env)
        script = self.root / "opt/AetherFlow/packages/package/install/installpackage-kiwix"
        return subprocess.run(
            ["bash", str(script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def close(self):
        self.tmp.cleanup()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


class TestKiwixInstaller(unittest.TestCase):
    def test_oci_whiteout_handling(self):
        # 1) Upper-layer explicit/opaque whiteouts deleting a required binary must fail closed.
        for label, whiteout_path in (
            ("explicit_binary", "usr/local/bin/.wh.kiwix-serve"),
            ("opaque_bin_dir", "usr/local/bin/.wh..wh..opq"),
            ("explicit_usr", ".wh.usr"),
        ):
            with self.subTest(case=label):
                with KiwixFixture(version="3.8.2") as fx:
                    payloads = fx._binary_payloads("3.8.2")

                    def lower(tf):
                        for name, data in payloads.items():
                            info = tarfile.TarInfo(f"usr/local/bin/{name}")
                            info.size = len(data)
                            info.mode = 0o755
                            tf.addfile(info, io.BytesIO(data))

                    def upper(tf):
                        wh = tarfile.TarInfo(whiteout_path)
                        wh.size = 0
                        tf.addfile(wh, io.BytesIO(b""))

                    fx.set_oci_layers([lower, upper])
                    res = fx.run_install()
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0, f"Expected whiteout {label} to fail closed")
                    self.assertIn("Expected kiwix-serve binary not found in official Kiwix OCI image", out)
                    self.assertFalse((fx.root / "opt/kiwix").exists())

        # 2) Upper-layer opaque whiteout + valid replacement binaries in same layer succeeds with new bytes.
        with KiwixFixture(version="3.8.2") as fx:
            old_payloads = fx._binary_payloads("3.8.2", tag="old-lower")
            new_payloads = fx._binary_payloads("3.8.2", tag="new-upper")
            fx.build_release_tarball("3.8.2", payloads=new_payloads)

            def lower(tf):
                for name, data in old_payloads.items():
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(data))

            def upper(tf):
                wh = tarfile.TarInfo("usr/local/bin/.wh..wh..opq")
                wh.size = 0
                tf.addfile(wh, io.BytesIO(b""))
                for name, data in new_payloads.items():
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(data))

            fx.set_oci_layers([lower, upper])
            res = fx.run_install()
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertIn("new-upper", (fx.root / "opt/kiwix/kiwix-serve").read_text())

        # 3) Conflicting explicit whiteout + binary in the same layer fails closed.
        with KiwixFixture(version="3.8.2") as fx:
            payloads = fx._binary_payloads("3.8.2")

            def conflicting(tf):
                wh = tarfile.TarInfo("usr/local/bin/.wh.kiwix-serve")
                wh.size = 0
                tf.addfile(wh, io.BytesIO(b""))
                for name, data in payloads.items():
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(data))

            fx.set_oci_layers([conflicting])
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Conflicting explicit whiteout", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())

    def test_oci_hostile_layer_paths_rejected_and_setuid_stripped(self):
        def _make_base_with(extra_fn):
            def builder(tf):
                for name, data in KiwixFixture._binary_payloads(None, "3.8.2").items():
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(data))
                extra_fn(tf)
            return builder

        def abs_entry(tf):
            info = tarfile.TarInfo("/usr/local/bin/evil")
            info.size = 4
            tf.addfile(info, io.BytesIO(b"evil"))

        def dotdot_entry(tf):
            info = tarfile.TarInfo("usr/local/bin/../../../etc/evil")
            info.size = 4
            tf.addfile(info, io.BytesIO(b"evil"))

        def backslash_entry(tf):
            info = tarfile.TarInfo(r"usr\local\bin\evil")
            info.size = 4
            tf.addfile(info, io.BytesIO(b"evil"))

        def symlink_parent(tf):
            info = tarfile.TarInfo("usr/local/bin")
            info.type = tarfile.SYMTYPE
            info.linkname = "/etc"
            tf.addfile(info)

        def symlink_binary(tf):
            for name, data in KiwixFixture._binary_payloads(None, "3.8.2").items():
                if name == "kiwix-serve":
                    info = tarfile.TarInfo("usr/local/bin/kiwix-serve")
                    info.type = tarfile.SYMTYPE
                    info.linkname = "/bin/sh"
                    tf.addfile(info)
                else:
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    tf.addfile(info, io.BytesIO(data))

        def hardlink_binary(tf):
            for name, data in KiwixFixture._binary_payloads(None, "3.8.2").items():
                if name == "kiwix-serve":
                    info = tarfile.TarInfo("usr/local/bin/kiwix-serve")
                    info.type = tarfile.LNKTYPE
                    info.linkname = "usr/local/bin/kiwix-manage"
                    tf.addfile(info)
                else:
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    tf.addfile(info, io.BytesIO(data))

        def fifo_binary(tf):
            for name, data in KiwixFixture._binary_payloads(None, "3.8.2").items():
                if name == "kiwix-serve":
                    info = tarfile.TarInfo("usr/local/bin/kiwix-serve")
                    info.type = tarfile.FIFOTYPE
                    tf.addfile(info)
                else:
                    info = tarfile.TarInfo(f"usr/local/bin/{name}")
                    info.size = len(data)
                    tf.addfile(info, io.BytesIO(data))

        hostile_cases = [
            ("absolute_path", _make_base_with(abs_entry), "Disallowed OCI layer member path"),
            ("dotdot_traversal", _make_base_with(dotdot_entry), "Path traversal in OCI layer member"),
            ("backslash_path", _make_base_with(backslash_entry), "Disallowed OCI layer member path"),
            ("symlink_parent", _make_base_with(symlink_parent), "Disallowed non-directory parent entry"),
            ("symlink_binary", symlink_binary, "Expected regular binary"),
            ("hardlink_binary", hardlink_binary, "Expected regular binary"),
            ("fifo_binary", fifo_binary, "Expected regular binary"),
        ]
        for label, builder, expected_msg in hostile_cases:
            with self.subTest(case=label):
                with KiwixFixture(version="3.8.2") as fx:
                    fx.set_oci_layers([builder])
                    res = fx.run_install()
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0, f"Hostile layer {label} should be rejected")
                    self.assertIn(expected_msg, out)
                    self.assertFalse((fx.root / "opt/kiwix").exists())
                    self.assertFalse((fx.root / "install/.kiwix.lock").exists())

        # Setuid bit inside OCI layer must be stripped to 0755 on staged binary.
        with KiwixFixture(version="3.8.2") as fx:
            fx.build_oci_layers("3.8.2", mode=0o4755)
            res = fx.run_install()
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            mode = stat.S_IMODE((fx.root / "opt/kiwix/kiwix-serve").stat().st_mode)
            self.assertEqual(mode, 0o755)

    def test_oci_vs_tarball_crosscheck_and_md5_fail_closed(self):
        for label, kw, expected_msg in (
            ("amd64_binary_mismatch", {"arch": "amd64", "tarball_mode": "mismatch"}, "Cross-check failed for kiwix-serve"),
            ("armhf_binary_mismatch", {"arch": "armhf", "tarball_mode": "mismatch"}, "Cross-check failed for kiwix-serve"),
            ("tarball_missing_binary", {"arch": "amd64", "tarball_mode": "missing-binary"}, "Expected kiwix-search binary not found"),
            ("tarball_download_fail", {"arch": "amd64", "tarball_mode": "download-fail"}, "Failed to download official HTTPS release tarball"),
            ("md5_sanity_mismatch", {"arch": "amd64", "md5_mode": "mismatch"}, "Published .md5 sanity check"),
        ):
            with self.subTest(case=label):
                with KiwixFixture(version="3.8.2", **kw) as fx:
                    res = fx.run_install()
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0, f"Expected fail-closed for {label}")
                    self.assertIn(expected_msg, out)
                    self.assertFalse((fx.root / "opt/kiwix").exists())
                    self.assertFalse((fx.root / "install/.kiwix.lock").exists())

        # Missing .md5 (404) does not block when OCI SHA-256 chain + tarball cross-check succeed.
        with KiwixFixture(version="3.8.2", md5_mode="missing") as fx:
            res = fx.run_install()
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)


if __name__ == "__main__":
    unittest.main()
