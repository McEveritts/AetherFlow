#!/usr/bin/env python3
"""Lifecycle, OCI + tarball cross-check integrity, library-refresh, and security tests for Kiwix."""
import hashlib
import io
import json
import os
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
_SCRIPT_SOURCE_CACHE = {}


def _get_common_helpers_raw():
    global _COMMON_HELPERS_CACHE
    if _COMMON_HELPERS_CACHE is None:
        source = read_common_sh_source()
        names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        _COMMON_HELPERS_CACHE = common_functions(*(n for n in names if n != "seed_jellyfin_master_user"))
    return _COMMON_HELPERS_CACHE


def _get_script_source(kind, name):
    key = (kind, name)
    if key not in _SCRIPT_SOURCE_CACHE:
        _SCRIPT_SOURCE_CACHE[key] = (ROOT / "packages/package" / kind / name).read_text()
    return _SCRIPT_SOURCE_CACHE[key]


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
failure = cfg('TEST_FAILURE', '')
version = cfg('TEST_VERSION', '3.8.2')
arch = cfg('TEST_ARCH', 'amd64')
sidecar_mode = cfg('TEST_SIDECAR_MODE', 'missing')         # missing | valid | mismatch | html | garbage
md5_mode = cfg('TEST_MD5_MODE', 'valid')                   # valid | mismatch | missing
tarball_mode = cfg('TEST_TARBALL_MODE', 'match')           # match | mismatch | missing-binary | download-fail
oci_mode = cfg('TEST_OCI_MODE', 'valid')                   # valid | manifest-mismatch | config-mismatch | config-os-mismatch | config-arch-mismatch | config-variant-mismatch | layer-mismatch | missing
oci_index_mode = cfg('TEST_OCI_INDEX_MODE', 'multi')       # multi | missing-platform | single-manifest
oversize_mode = cfg('TEST_OVERSIZE_MODE', '')              # '' | token | index | sidecar-sha256 | tarball
mountpoints_raw = cfg('TEST_MOUNTPOINTS', '[]')
try:
    mountpoints = {p.rstrip('/') or '/' for p in json.loads(mountpoints_raw)}
except Exception:
    mountpoints = set()

stdin_text = ''
if command == 'curl' and '-K' in args and '-' in args:
    stdin_text = sys.stdin.read()

record = {'cmd': command, 'args': args}
if command == 'curl' and stdin_text:
    record['stdin_has_bearer'] = ('Authorization: Bearer fixture-oci-token' in stdin_text)
with (root / 'commands.jsonl').open('a') as log:
    log.write(json.dumps(record) + '\n')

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
    target_path = next((a for a in reversed(args) if not a.startswith('-')), '')
    norm = target_path.rstrip('/') or '/'
    # Mirror util-linux >= 2.39 (exit 32 for non-mountpoint, 0 for mountpoint)
    sys.exit(0 if norm in mountpoints else 32)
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
        if failure == 'stop':
            sys.exit(1)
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

    def emit_oversize(cap_bytes):
        # Emit cap_bytes + 128 KiB in chunks, ignoring --max-filesize (simulates curl < 8.4 chunked transfer).
        chunk = b'X' * 65536
        remaining = cap_bytes + 131072
        try:
            while remaining > 0:
                n = min(len(chunk), remaining)
                sys.stdout.buffer.write(chunk[:n])
                sys.stdout.buffer.flush()
                remaining -= n
        except BrokenPipeError:
            sys.exit(141)
        sys.exit(0)

    # Readiness check against loopback
    if url.startswith(('http://127.0.0.1:', 'http://[::1]:', 'http://127.0.0.2:')):
        if failure == 'readiness':
            sys.exit(22)
        emit_bytes(b'<?xml version="1.0" encoding="UTF-8"?><feed><title>OPDS Catalog Root</title></feed>\n')
        sys.exit(0)

    # GitHub latest release redirect / API
    if 'github.com/kiwix/kiwix-tools/releases/latest' in url:
        if '-w' in args and '%{url_effective}' in args:
            print(f'https://github.com/kiwix/kiwix-tools/releases/tag/{version}')
            sys.exit(0)
        emit_bytes(json.dumps({'tag_name': version, 'assets': []}).encode())
        sys.exit(0)
    if 'api.github.com/repos/kiwix/kiwix-tools/releases/latest' in url:
        emit_bytes(json.dumps({'tag_name': version, 'assets': []}).encode())
        sys.exit(0)

    # download.kiwix.org sidecars & tarball
    if url.startswith('https://download.kiwix.org/release/kiwix-tools/'):
        tar_bytes = (root / 'release.tar.gz').read_bytes()
        tar_sha = hashlib.sha256(tar_bytes).hexdigest()
        tar_md5 = hashlib.md5(tar_bytes).hexdigest()
        bare = url.split('?', 1)[0]
        if bare.endswith('.sha256'):
            if oversize_mode == 'sidecar-sha256':
                emit_oversize(65536)
            if sidecar_mode == 'missing':
                sys.exit(22)
            if sidecar_mode == 'html':
                emit_bytes(b'<!doctype html><html><body>Captive portal</body></html>\n')
                sys.exit(0)
            if sidecar_mode == 'garbage':
                emit_bytes(b'temporary mirror maintenance notice\n')
                sys.exit(0)
            digest = '0' * 64 if sidecar_mode == 'mismatch' else tar_sha
            name = bare.rsplit('/', 1)[-1][:-len('.sha256')]
            emit_bytes(f'{digest}  {name}\n'.encode())
            sys.exit(0)
        if bare.endswith('.md5'):
            if md5_mode == 'missing':
                sys.exit(22)
            digest = '0' * 32 if md5_mode == 'mismatch' else tar_md5
            name = bare.rsplit('/', 1)[-1][:-len('.md5')]
            emit_bytes(f'{digest}  {name}\n'.encode())
            sys.exit(0)
        if bare.endswith('.tar.gz'):
            if oversize_mode == 'tarball':
                # Stream beyond 128 MiB cap; reader aborts immediately after cap is exceeded.
                emit_oversize(134217728)
            if tarball_mode == 'download-fail':
                sys.exit(22)
            emit_bytes(tar_bytes)
            sys.exit(0)
        sys.exit(22)

    # ghcr.io OCI registry
    if url.startswith('https://ghcr.io/token'):
        if oversize_mode == 'token':
            emit_oversize(65536)
        if oci_mode == 'missing':
            sys.exit(22)
        emit_bytes(json.dumps({'token': 'fixture-oci-token'}).encode())
        sys.exit(0)
    if url.startswith('https://ghcr.io/v2/kiwix/kiwix-tools/'):
        if oci_mode == 'missing':
            sys.exit(22)
        resource = url.removeprefix('https://ghcr.io/v2/kiwix/kiwix-tools/')
        if oversize_mode == 'index' and resource == f'manifests/{version}':
            emit_oversize(1048576)

        # Load ordered OCI layer files
        layer_files = sorted((root / 'oci-layers').glob('*.tar.gz'))
        layer_entries = []
        layer_blobs = {}
        for idx, lf in enumerate(layer_files):
            lb = lf.read_bytes()
            sha = f'{idx:064x}' if oci_mode == 'layer-mismatch' else hashlib.sha256(lb).hexdigest()
            digest = 'sha256:' + sha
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
        if oci_mode == 'config-os-mismatch':
            cfg_doc['os'] = 'darwin'
        elif oci_mode == 'config-arch-mismatch':
            cfg_doc['architecture'] = 'ppc64le' if host_oci_arch != 'ppc64le' else 'amd64'
        elif oci_mode == 'config-variant-mismatch':
            cfg_doc['variant'] = 'v7' if host_oci_arch == 'arm' else 'v3'

        cfg_bytes = json.dumps(cfg_doc).encode()
        cfg_digest = 'sha256:' + hashlib.sha256(cfg_bytes).hexdigest()
        manifest_bytes = json.dumps({
            'schemaVersion': 2,
            'config': {'digest': cfg_digest, 'size': len(cfg_bytes)},
            'layers': layer_entries,
        }).encode()
        manifest_digest = 'sha256:' + hashlib.sha256(manifest_bytes).hexdigest()

        # Build realistic multi-arch index with Buildx attestations + decoy variants
        other_digest = 'sha256:' + ('a' * 64)
        decoy_v3_digest = 'sha256:' + ('b' * 64)
        manifests = [
            {'digest': other_digest, 'size': 600, 'platform': {'os': 'unknown', 'architecture': 'unknown'}},
            {'digest': decoy_v3_digest, 'size': 600, 'platform': {'os': 'linux', 'architecture': 'amd64', 'variant': 'v3'}},
        ]
        for plat_arch, plat_var in (('amd64', ''), ('arm64', ''), ('arm', 'v7'), ('arm', 'v6'), ('386', '')):
            is_host = (plat_arch == host_oci_arch and plat_var == host_oci_variant)
            if is_host and oci_index_mode == 'missing-platform':
                continue
            plat = {'os': 'linux', 'architecture': plat_arch}
            if plat_var:
                plat['variant'] = plat_var
            manifests.append({
                'digest': manifest_digest if is_host else other_digest,
                'size': len(manifest_bytes) if is_host else 600,
                'platform': plat,
            })
        manifests.append({'digest': other_digest, 'size': 600, 'platform': {'os': 'unknown', 'architecture': 'unknown'}})

        index_bytes = manifest_bytes if oci_index_mode == 'single-manifest' else json.dumps({
            'schemaVersion': 2,
            'manifests': manifests,
        }).encode()

        if resource == f'manifests/{version}':
            emit_bytes(index_bytes)
            sys.exit(0)
        if resource == f'manifests/{manifest_digest}':
            payload = (manifest_bytes[:-1] + b' }') if oci_mode == 'manifest-mismatch' else manifest_bytes
            # Keep same length on mismatch so digest check (not only size) is exercised
            if oci_mode == 'manifest-mismatch':
                payload = manifest_bytes.replace(b'"schemaVersion": 2', b'"schemaVersion": 9', 1)
            emit_bytes(payload)
            sys.exit(0)
        if resource == f'blobs/{cfg_digest}':
            payload = cfg_bytes.replace(b'"linux"', b'"linuX"', 1) if oci_mode == 'config-mismatch' else cfg_bytes
            emit_bytes(payload)
            sys.exit(0)
        if resource in layer_blobs:
            emit_bytes(layer_blobs[resource])
            sys.exit(0)
        sys.exit(22)

    sys.exit(22)
'''


class KiwixFixture:
    """Isolated disposable root with rebased real installer/remover + mocked host commands."""

    def __init__(
        self,
        version="3.8.2",
        arch="amd64",
        sidecar_mode="missing",
        md5_mode="valid",
        tarball_mode="match",
        oci_mode="valid",
        oci_index_mode="multi",
        oversize_mode="",
        mountpoints=(),
    ):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-kiwix-test-", dir="/var/tmp")
        self.root = Path(self.tmp.name)
        self.version = version
        self.arch = arch
        self.sidecar_mode = sidecar_mode
        self.md5_mode = md5_mode
        self.tarball_mode = tarball_mode
        self.oci_mode = oci_mode
        self.oci_index_mode = oci_index_mode
        self.oversize_mode = oversize_mode
        self.mountpoints = list(mountpoints)

        for rel in (
            "opt/AetherFlow/packages",
            "opt",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/lib",
            "var/backups",
            "var/tmp",
            "install",
            "mnt/media/zim",
            "home/alice/zim",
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

    def _write_env_snap(self, failure=""):
        (self.root / ".af-test-env.json").write_text(json.dumps({
            "TEST_ROOT": str(self.root),
            "TEST_VERSION": self.version,
            "TEST_ARCH": self.arch,
            "TEST_SIDECAR_MODE": self.sidecar_mode,
            "TEST_MD5_MODE": self.md5_mode,
            "TEST_TARBALL_MODE": self.tarball_mode,
            "TEST_OCI_MODE": self.oci_mode,
            "TEST_OCI_INDEX_MODE": self.oci_index_mode,
            "TEST_OVERSIZE_MODE": self.oversize_mode,
            "TEST_MOUNTPOINTS": json.dumps([str(p) for p in self.mountpoints]),
            "TEST_FAILURE": failure,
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

        # Lightweight shell exec shim for python3 avoids double-Python startup overhead.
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
        common_out = self.root / "opt/AetherFlow/packages/common.sh"
        common_out.write_text(helpers + overrides)

        for kind, name in (("install", "installpackage-kiwix"), ("remove", "removepackage-kiwix")):
            src = _get_script_source(kind, name)
            dst = self.root / "opt/AetherFlow/packages/package" / kind / name
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_text(self.rewrite(src))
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

    def run_script(self, script_rel, extra_env=None, failure=""):
        self._write_env_snap(failure=failure)
        env = {
            "PATH": f"{self.root / 'mock-bin'}:/usr/bin:/bin",
            "HOME": str(self.root),
            "TEST_ROOT": str(self.root),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "var/tmp"),
            "AF_READINESS_ATTEMPTS": "2",
        }
        if extra_env:
            env.update(extra_env)
        script = self.root / "opt/AetherFlow/packages/package" / script_rel
        return subprocess.run(
            ["bash", str(script)],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def run_install(self, extra_env=None, failure=""):
        return self.run_script("install/installpackage-kiwix", extra_env=extra_env, failure=failure)

    def run_remove(self, extra_env=None, failure=""):
        return self.run_script("remove/removepackage-kiwix", extra_env=extra_env, failure=failure)

    def commands(self):
        log = self.root / "commands.jsonl"
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text().splitlines() if line.strip()]

    def close(self):
        self.tmp.cleanup()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


class TestKiwixInstaller(unittest.TestCase):

    def test_fresh_install_oci_primary_crosscheck_hardening_timeout_and_token_safety(self):
        with KiwixFixture(version="3.8.2", arch="amd64") as fx:
            res = fx.run_install({"AF_APP_PORT": "8500"})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            # Version receipt and lock written
            self.assertEqual((fx.root / "opt/kiwix/.af-version").read_text().strip(), "3.8.2")
            self.assertTrue((fx.root / "install/.kiwix.lock").is_file())

            # Binaries & refresh helper installed and executable
            for name in ("kiwix-serve", "kiwix-manage", "kiwix-search", "af-kiwix-refresh-library"):
                p = fx.root / "opt/kiwix" / name
                self.assertTrue(p.is_file(), f"missing {name}")
                self.assertTrue(os.access(p, os.X_OK), f"not executable: {name}")

            # Refresh helper must pass bash -n
            syntax = subprocess.run(
                ["bash", "-n", str(fx.root / "opt/kiwix/af-kiwix-refresh-library")],
                capture_output=True, text=True,
            )
            self.assertEqual(syntax.returncode, 0, syntax.stderr)

            # Default library dir & valid empty library.xml created
            self.assertTrue((fx.root / "var/lib/kiwix/zim").is_dir())
            lib_xml = (fx.root / "var/lib/kiwix/library.xml").read_text()
            self.assertIn("<library", lib_xml)

            # kiwix.env has KIWIX_LIBRARY_DIR only — no dead KIWIX_BIND_ADDRESS / KIWIX_PORT / KIWIX_LIBRARY_XML
            env_text = (fx.root / "etc/kiwix/kiwix.env").read_text()
            self.assertIn(f"KIWIX_LIBRARY_DIR={fx.root}/var/lib/kiwix/zim\n", env_text)
            self.assertNotIn("KIWIX_BIND_ADDRESS=", env_text)
            self.assertNotIn("KIWIX_PORT=", env_text)
            self.assertNotIn("KIWIX_LIBRARY_XML=", env_text)

            # Unit hardening, ordering (no RequiresMountsFor=), TimeoutStartSec, ExecStartPre, ExecStart flags
            unit = (fx.root / "etc/systemd/system/af-kiwix.service").read_text()
            self.assertIn("After=network-online.target local-fs.target remote-fs.target\n", unit)
            self.assertIn("User=kiwix\n", unit)
            self.assertIn("Group=kiwix\n", unit)
            self.assertIn("TimeoutStartSec=600\n", unit)
            self.assertIn(f"ExecStartPre={fx.root}/opt/kiwix/af-kiwix-refresh-library\n", unit)
            self.assertIn(
                f"ExecStart={fx.root}/opt/kiwix/kiwix-serve --address=127.0.0.1 --port=8500 "
                f"--library --monitorLibrary --skipInvalid {fx.root}/var/lib/kiwix/library.xml\n",
                unit,
            )
            self.assertIn("NoNewPrivileges=yes\n", unit)
            self.assertIn("CapabilityBoundingSet=\n", unit)
            self.assertIn("AmbientCapabilities=\n", unit)
            self.assertIn("ProtectSystem=strict\n", unit)
            self.assertIn("ProtectHome=true\n", unit)
            self.assertIn("PrivateTmp=yes\n", unit)
            self.assertIn("MemoryDenyWriteExecute=yes\n", unit)
            self.assertIn(f"ReadWritePaths={fx.root}/var/lib/kiwix\n", unit)
            self.assertIn(f"ReadOnlyPaths={fx.root}/var/lib/kiwix/zim\n", unit)
            self.assertNotIn("RequiresMountsFor=", unit)

            # Default readiness attempts is 120 (N6), keeping TimeoutStartSec=600 for ExecStartPre
            installer_src = (ROOT / "packages/package/install/installpackage-kiwix").read_text()
            self.assertIn("KIWIX_DEFAULT_READINESS_ATTEMPTS=120\n", installer_src)

            # Progress milestones
            self.assertIn("[PROGRESS:10]", res.stdout)
            self.assertIn("[PROGRESS:100]", res.stdout)

            # Inspect curl calls: OCI + official HTTPS tarball cross-check + .md5 sanity check,
            # bearer token NEVER in argv (sent via -K - stdin), --max-filesize capped, ZERO .zim downloads.
            curl_records = [c for c in fx.commands() if c["cmd"] == "curl"]
            urls = [a for rec in curl_records for a in rec["args"] if a.startswith(("http://", "https://"))]
            self.assertTrue(any("ghcr.io/token" in u for u in urls))
            self.assertTrue(any("ghcr.io/v2/kiwix/kiwix-tools/manifests/3.8.2" in u for u in urls))
            self.assertTrue(any("kiwix-tools_linux-x86_64-3.8.2.tar.gz" in u for u in urls))
            self.assertTrue(any("kiwix-tools_linux-x86_64-3.8.2.tar.gz.md5" in u for u in urls))
            self.assertTrue(any(u == "http://127.0.0.1:8500/catalog/v2/root.xml" for u in urls))
            for u in urls:
                self.assertFalse(u.lower().endswith(".zim"), f"Unexpected ZIM download URL: {u}")
            for rec in curl_records:
                argv = rec["args"]
                self.assertFalse(any("fixture-oci-token" in a for a in argv), f"Bearer token leaked in curl argv: {argv}")
                https_urls = [a for a in argv if a.startswith("https://")]
                if https_urls:
                    self.assertIn("--proto", argv)
                    self.assertIn("--proto-redir", argv)
                if any("ghcr.io/v2/kiwix/kiwix-tools/" in u for u in https_urls):
                    self.assertIn("-K", argv)
                    self.assertTrue(rec.get("stdin_has_bearer"), f"Missing bearer header on -K - stdin: {rec}")
                    self.assertIn("--max-filesize", argv)

    def test_oci_manifest_digest_mismatch_fails_closed(self):
        with KiwixFixture(version="3.8.2", oci_mode="manifest-mismatch") as fx:
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Kiwix OCI manifest SHA-256 digest mismatch", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

    def test_oci_config_digest_mismatch_fails_closed(self):
        with KiwixFixture(version="3.8.2", oci_mode="config-mismatch") as fx:
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Kiwix OCI configuration SHA-256 digest mismatch", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

    def test_oci_config_platform_mismatch_fails_closed(self):
        for arch, mode, expected_msg in (
            ("amd64", "config-os-mismatch", "Kiwix OCI config OS mismatch"),
            ("amd64", "config-arch-mismatch", "Kiwix OCI config architecture mismatch"),
            ("amd64", "config-variant-mismatch", "Kiwix OCI config unexpected variant"),
            ("armhf", "config-arch-mismatch", "Kiwix OCI config architecture mismatch"),
            ("armhf", "config-variant-mismatch", "Kiwix OCI config variant mismatch"),
        ):
            with self.subTest(arch=arch, mode=mode):
                with KiwixFixture(version="3.8.2", arch=arch, oci_mode=mode) as fx:
                    res = fx.run_install()
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0)
                    self.assertIn(expected_msg, out)
                    self.assertIn("platform configuration does not match", out)
                    self.assertFalse((fx.root / "opt/kiwix").exists())
                    self.assertFalse((fx.root / "install/.kiwix.lock").exists())

    def test_oci_missing_platform_fails_closed(self):
        with KiwixFixture(version="3.8.2", arch="arm64", oci_index_mode="missing-platform") as fx:
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("No matching OCI platform manifest for linux/arm64", out)
            self.assertIn("Failed to stage Kiwix Tools", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

    def test_oci_single_manifest_tag_accepts_matching_and_refuses_mismatched_config(self):
        with KiwixFixture(version="3.8.2", arch="amd64", oci_index_mode="single-manifest", oci_mode="valid") as fx:
            res = fx.run_install()
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx.root / "install/.kiwix.lock").is_file())

        with KiwixFixture(version="3.8.2", arch="arm64", oci_index_mode="single-manifest", oci_mode="config-arch-mismatch") as fx:
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Kiwix OCI config architecture mismatch", out)
            self.assertIn("platform configuration does not match", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

    def test_oci_layer_sha256_mismatch_fails_closed(self):
        with KiwixFixture(version="3.8.2", oci_mode="layer-mismatch") as fx:
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Kiwix OCI layer SHA-256 digest mismatch", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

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
        hostile_cases = []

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

    def test_sidecar_sha256_and_operator_pin_are_additional_never_bypass_oci(self):
        # 1) Valid .sha256 sidecar STILL runs full OCI chain + cross-check (never skips ghcr.io).
        with KiwixFixture(version="3.8.2", sidecar_mode="valid", oci_mode="valid") as fx:
            res = fx.run_install()
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            urls = [a for c in fx.commands() if c["cmd"] == "curl" for a in c["args"] if a.startswith("https://")]
            self.assertTrue(any("ghcr.io/v2/kiwix/kiwix-tools/" in u for u in urls), urls)
            self.assertTrue(any(u.endswith(".tar.gz.sha256") for u in urls), urls)

        # 2) Valid .sha256 sidecar with unavailable OCI MUST fail closed (sidecar never replaces OCI).
        with KiwixFixture(version="3.8.2", sidecar_mode="valid", oci_mode="missing") as fx:
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Failed to stage Kiwix Tools", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

        # 3) Valid .sha256 sidecar with tampered tarball (matching its own sidecar, disagreeing with OCI)
        # MUST fail closed on byte-identity cross-check.
        with KiwixFixture(version="3.8.2", sidecar_mode="valid", oci_mode="valid", tarball_mode="mismatch") as fx:
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Cross-check failed for kiwix-serve", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

        # 4) Mismatched .sha256 sidecar MUST fail closed even when OCI + tarball match.
        with KiwixFixture(version="3.8.2", sidecar_mode="mismatch", oci_mode="valid") as fx:
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("SHA-256 digest mismatch", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

        # 5) 200 HTML or garbage .sha256 probe is ignored with warning and continues with OCI + tarball cross-check.
        for probe in ("html", "garbage"):
            with self.subTest(probe=probe):
                with KiwixFixture(version="3.8.2", sidecar_mode=probe, oci_mode="valid") as fx:
                    res = fx.run_install()
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    urls = [a for c in fx.commands() if c["cmd"] == "curl" for a in c["args"] if a.startswith("https://")]
                    self.assertTrue(any("ghcr.io" in u for u in urls))

        # 6) Operator-pinned AF_KIWIX_SHA256 is ADDITIONAL (never skips OCI + cross-check):
        #    - Mismatch fails closed even when OCI matches.
        #    - Valid pin with unavailable OCI fails closed.
        #    - Valid pin + valid OCI + matching tarball succeeds and consults ghcr.io.
        with KiwixFixture(version="3.8.2", sidecar_mode="missing", oci_mode="valid") as fx:
            good_sha = hashlib.sha256((fx.root / "release.tar.gz").read_bytes()).hexdigest()
            r_bad = fx.run_install({"AF_KIWIX_SHA256": "f" * 64})
            self.assertNotEqual(r_bad.returncode, 0)
            self.assertIn("SHA-256 digest mismatch", r_bad.stdout + r_bad.stderr)
            self.assertFalse((fx.root / "opt/kiwix").exists())

            r_good = fx.run_install({"AF_KIWIX_SHA256": good_sha})
            self.assertEqual(r_good.returncode, 0, r_good.stdout + r_good.stderr)
            urls_good = [a for c in fx.commands() if c["cmd"] == "curl" for a in c["args"] if a.startswith("https://")]
            self.assertTrue(any("ghcr.io/v2/kiwix/kiwix-tools/" in u for u in urls_good), urls_good)

        with KiwixFixture(version="3.8.2", sidecar_mode="missing", oci_mode="missing") as fx:
            good_sha = hashlib.sha256((fx.root / "release.tar.gz").read_bytes()).hexdigest()
            r_no_oci = fx.run_install({"AF_KIWIX_SHA256": good_sha})
            self.assertNotEqual(r_no_oci.returncode, 0)
            self.assertIn("Failed to stage Kiwix Tools", r_no_oci.stdout + r_no_oci.stderr)
            self.assertFalse((fx.root / "opt/kiwix").exists())

    def test_missing_sidecar_and_unavailable_oci_fails_closed(self):
        with KiwixFixture(version="3.8.2", sidecar_mode="missing", oci_mode="missing") as fx:
            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Failed to stage Kiwix Tools", out)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "etc/kiwix").exists())
            self.assertFalse((fx.root / "var/lib/kiwix").exists())
            self.assertFalse((fx.root / "etc/systemd/system/af-kiwix.service").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

    def test_architecture_mapping_arm64_and_armhf_armv6(self):
        for deb_arch, expected_tar_arch in (("arm64", "aarch64"), ("armhf", "armv6")):
            with self.subTest(arch=deb_arch):
                with KiwixFixture(version="3.8.2", arch=deb_arch) as fx:
                    res = fx.run_install()
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    urls = [
                        a for c in fx.commands() if c["cmd"] == "curl"
                        for a in c["args"] if a.startswith("https://")
                    ]
                    self.assertTrue(
                        any(f"kiwix-tools_linux-{expected_tar_arch}-3.8.2.tar.gz" in u for u in urls),
                        urls,
                    )

    def test_bind_address_127_0_0_1_only_validation(self):
        # Only 127.0.0.1 is accepted (gateway proxies exclusively to 127.0.0.1);
        # ::1, other 127.x addresses, wildcards, and keywords fail closed before mutation.
        with KiwixFixture(version="3.8.2") as fx:
            for bad_bind in (
                "::1", "[::1]", "127.0.0.2", "127.0.1.1", "0.0.0.0", "::",
                "localhost", "all", "ipv4", "ipv6", "192.168.1.5", "bad host",
            ):
                with self.subTest(bind=bad_bind):
                    res = fx.run_install({"AF_BIND_ADDRESS": bad_bind})
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0, f"Expected failure for AF_BIND_ADDRESS={bad_bind}")
                    self.assertIn("only 127.0.0.1 is supported", out)
                    self.assertFalse((fx.root / "opt/kiwix").exists())

        # Explicit 127.0.0.1 succeeds, and an update heals a legacy --address=::1 unit back to 127.0.0.1.
        with KiwixFixture(version="3.8.1") as fx:
            r1 = fx.run_install({"AF_BIND_ADDRESS": "127.0.0.1", "AF_APP_PORT": "8502"})
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            unit_path = fx.root / "etc/systemd/system/af-kiwix.service"
            self.assertIn("--address=127.0.0.1 --port=8502", unit_path.read_text())
            urls = [a for c in fx.commands() if c["cmd"] == "curl" for a in c["args"] if a.startswith("http://")]
            self.assertTrue(any(u == "http://127.0.0.1:8502/catalog/v2/root.xml" for u in urls), urls)

            # Simulate legacy unit with unreachable ::1; update restores 127.0.0.1
            unit_path.write_text(unit_path.read_text().replace("--address=127.0.0.1", "--address=::1"))
            fx.version = "3.8.2"
            fx.build_artifacts("3.8.2")
            r2 = fx.run_install({"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "8502"})
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            self.assertIn("--address=127.0.0.1 --port=8502", unit_path.read_text())

    def test_external_library_dir_spaces_home_mounts_and_update_reinstall(self):
        with KiwixFixture(version="3.8.1") as fx:
            ext_dir = fx.root / "mnt/media/My ZIMs"
            ext_dir.mkdir(parents=True, exist_ok=True)
            sentinel_zim = ext_dir / "wikipedia_en_mini.zim"
            sentinel_zim.write_bytes(b"ZIM\x04fake-zim-bytes")

            res = fx.run_install({"AF_KIWIX_LIBRARY_DIR": str(ext_dir), "AF_APP_PORT": "8505"})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            env_file = fx.root / "etc/kiwix/kiwix.env"
            self.assertIn(f'KIWIX_LIBRARY_DIR="{ext_dir}"\n', env_file.read_text())
            unit = (fx.root / "etc/systemd/system/af-kiwix.service").read_text()
            self.assertIn("After=network-online.target local-fs.target remote-fs.target\n", unit)
            self.assertNotIn("RequiresMountsFor=", unit)
            self.assertIn(f'ReadOnlyPaths="-{ext_dir}"\n', unit)
            self.assertNotIn(f'ReadWritePaths={ext_dir}', unit)
            self.assertNotIn(f'ReadWritePaths="{ext_dir}"', unit)

            # Installer must never chown the external operator directory
            chown_args = [c["args"] for c in fx.commands() if c["cmd"] == "chown"]
            self.assertFalse(any(str(ext_dir) in " ".join(a) for a in chown_args), chown_args)

            # Operator edits kiwix.env (including indented key, custom note/flag, and legacy dead keys)
            # and runs Update from Marketplace (no AF_KIWIX_LIBRARY_DIR env var).
            home_dir = fx.root / "home/alice/zim"
            env_file.write_text(
                "# operator note\n"
                "KIWIX_PORT=9999\n"
                "KIWIX_BIND_ADDRESS=0.0.0.0\n"
                "KIWIX_LIBRARY_XML=/tmp/bogus.xml\n"
                f"  KIWIX_LIBRARY_DIR={home_dir}\n"
                "KIWIX_CUSTOM_FLAG=preserved\n"
            )
            fx.version = "3.8.2"
            fx.build_artifacts("3.8.2")
            res2 = fx.run_install({"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "8505"})
            self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

            updated_env = env_file.read_text()
            self.assertEqual(updated_env.count("KIWIX_LIBRARY_DIR="), 1)
            self.assertIn(f"KIWIX_LIBRARY_DIR={home_dir}\n", updated_env)
            self.assertIn("# operator note\n", updated_env)
            self.assertIn("KIWIX_CUSTOM_FLAG=preserved\n", updated_env)
            self.assertNotIn("KIWIX_PORT=", updated_env)
            self.assertNotIn("KIWIX_BIND_ADDRESS=", updated_env)
            self.assertNotIn("KIWIX_LIBRARY_XML=", updated_env)
            self.assertEqual((fx.root / "opt/kiwix/.af-version").read_text().strip(), "3.8.2")
            self.assertEqual(sentinel_zim.read_bytes(), b"ZIM\x04fake-zim-bytes")

            # Unit updated to ProtectHome=read-only, - prefixed ReadOnlyPaths=, soft fs ordering (no RequiresMountsFor=)
            unit2 = (fx.root / "etc/systemd/system/af-kiwix.service").read_text()
            self.assertIn("After=network-online.target local-fs.target remote-fs.target\n", unit2)
            self.assertIn("ProtectHome=read-only\n", unit2)
            self.assertNotIn("RequiresMountsFor=", unit2)
            self.assertIn(f"ReadOnlyPaths=-{home_dir}\n", unit2)

            # Same-version reinstall succeeds and keeps operator config
            res3 = fx.run_install({"AF_PACKAGE_ACTION": "reinstall", "AF_APP_PORT": "8505"})
            self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
            self.assertIn("KIWIX_CUSTOM_FLAG=preserved\n", env_file.read_text())

    def test_invalid_and_forbidden_library_dir_overrides_rejected_before_mutation(self):
        with KiwixFixture(version="3.8.2") as fx:
            regular_file = fx.root / "mnt/media/not-a-dir"
            regular_file.write_text("file\n")

            symlink_dir = fx.root / "mnt/media/zim-link"
            symlink_dir.symlink_to(fx.root / "mnt/media/zim")

            ancestor_link = fx.root / "mnt/link-ancestor"
            ancestor_link.symlink_to(fx.root / "mnt/media")

            for rel in (
                "opt/kiwix/sub", "var/tmp/zim", "run/zim", "etc/kiwix/sub",
                "var/lib/kiwix/library", "var/lib/kiwix/zim/sub",
            ):
                (fx.root / rel).mkdir(parents=True, exist_ok=True)
            percent_dir = fx.root / "mnt/media/100%t"
            percent_dir.mkdir(parents=True, exist_ok=True)

            bad_cases = [
                ("relative", "mnt/media/zim", "must be an absolute path"),
                ("traversal", f"{fx.root}/mnt/media/../etc", "traversal segments"),
                ("missing", f"{fx.root}/mnt/media/does-not-exist", "does not exist or is not a directory"),
                ("regular_file", str(regular_file), "non-directory path"),
                ("symlink_leaf", str(symlink_dir), "symlink"),
                ("symlink_ancestor", f"{ancestor_link}/zim", "symlink"),
                ("root_itself", "/", "cannot be '/'"),
                ("state_root", f"{fx.root}/var/lib/kiwix", "Refusing non-default path inside"),
                ("state_subdir", f"{fx.root}/var/lib/kiwix/library", "Refusing non-default path inside"),
                ("state_zim_subdir", f"{fx.root}/var/lib/kiwix/zim/sub", "Refusing non-default path inside"),
                ("under_opt_kiwix", f"{fx.root}/opt/kiwix/sub", "Refusing forbidden path"),
                ("under_tmp", "/tmp/kiwix-zim", "Refusing forbidden path"),
                ("under_var_tmp", f"{fx.root}/var/tmp/zim", "Refusing forbidden path"),
                ("under_proc", "/proc/self", "Refusing forbidden path"),
                ("under_sys", "/sys/kernel", "Refusing forbidden path"),
                ("under_dev", "/dev/shm", "Refusing forbidden path"),
                ("under_run", f"{fx.root}/run/zim", "Refusing forbidden path"),
                ("under_etc", f"{fx.root}/etc/kiwix/sub", "Refusing forbidden path"),
                ("under_boot", "/boot/grub", "Refusing forbidden path"),
                ("percent_specifier", str(percent_dir), "disallowed shell or systemd quoting/specifier"),
                ("control_char", f"{fx.root}/mnt/media/zim\x07", "disallowed control characters"),
                ("semicolon_injection", f"{fx.root}/mnt/media/zim;id", "disallowed shell or systemd quoting/specifier"),
                ("newline_injection", f"{fx.root}/mnt/media/zim\nExecStart=/bin/sh", "disallowed control characters"),
            ]
            for label, bad_path, expected_msg in bad_cases:
                with self.subTest(case=label, path=bad_path):
                    res = fx.run_install({"AF_KIWIX_LIBRARY_DIR": bad_path})
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0, f"Expected failure for {label}: {bad_path}")
                    self.assertIn(expected_msg, out)
                    self.assertFalse((fx.root / "opt/kiwix/kiwix-serve").exists())
                    self.assertFalse((fx.root / "install/.kiwix.lock").exists())

    def test_symlink_safe_permissions_and_operator_mode_preservation(self):
        # 1) Operator-adjusted permissions on /var/lib/kiwix/zim are preserved on update.
        with KiwixFixture(version="3.8.1") as fx:
            r1 = fx.run_install()
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            zim_dir = fx.root / "var/lib/kiwix/zim"
            self.assertEqual(stat.S_IMODE(zim_dir.stat().st_mode), 0o755)

            zim_dir.chmod(0o770)
            fx.version = "3.8.2"
            fx.build_artifacts("3.8.2")
            r2 = fx.run_install({"AF_PACKAGE_ACTION": "update"})
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            self.assertEqual(stat.S_IMODE(zim_dir.stat().st_mode), 0o770)

        # 2) Symlinked /var/lib/kiwix/zim refused without modifying target permissions.
        with KiwixFixture(version="3.8.2") as fx:
            victim = fx.root / "mnt/media/victim-secret"
            victim.write_text("secret\n")
            victim.chmod(0o600)
            (fx.root / "var/lib/kiwix").mkdir(parents=True, exist_ok=True)
            (fx.root / "var/lib/kiwix/zim").symlink_to(victim)

            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("symlink", out.lower())
            self.assertEqual(stat.S_IMODE(victim.stat().st_mode), 0o600)
            self.assertEqual(victim.read_text(), "secret\n")

        # 3) Symlinked /var/lib/kiwix/library.xml refused without touching target.
        with KiwixFixture(version="3.8.2") as fx:
            victim = fx.root / "mnt/media/victim-xml"
            victim.write_text("untouched\n")
            victim.chmod(0o600)
            (fx.root / "var/lib/kiwix").mkdir(parents=True, exist_ok=True)
            (fx.root / "var/lib/kiwix/library.xml").symlink_to(victim)

            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertTrue("eloop" in out.lower() or "symbolic link" in out.lower() or "too many levels" in out.lower(), out)
            self.assertEqual(stat.S_IMODE(victim.stat().st_mode), 0o600)
            self.assertEqual(victim.read_text(), "untouched\n")

        # 4) Symlinked /etc/kiwix/kiwix.env refused without touching target.
        with KiwixFixture(version="3.8.2") as fx:
            victim = fx.root / "mnt/media/victim-env"
            victim.write_text("untouched\n")
            victim.chmod(0o600)
            (fx.root / "etc/kiwix").mkdir(parents=True, exist_ok=True)
            (fx.root / "etc/kiwix/kiwix.env").symlink_to(victim)

            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertTrue("eloop" in out.lower() or "symbolic link" in out.lower() or "too many levels" in out.lower(), out)
            self.assertEqual(stat.S_IMODE(victim.stat().st_mode), 0o600)
            self.assertEqual(victim.read_text(), "untouched\n")

    def test_refresh_library_helper_batch_corrupt_symlink_and_last_env_line_wins(self):
        with KiwixFixture(version="3.8.2") as fx:
            res = fx.run_install()
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            helper = fx.root / "opt/kiwix/af-kiwix-refresh-library"
            lib_dir = fx.root / "var/lib/kiwix/zim"
            lib_xml = fx.root / "var/lib/kiwix/library.xml"
            env_file = fx.root / "etc/kiwix/kiwix.env"

            # Realistic batch-supporting mock kiwix-manage (accepts add a.zim b.zim ...;
            # fails whole call if any input is corrupt, even corrupting candidate file).
            mock_manage = fx.root / "mock-kiwix-manage"
            mock_manage.write_text(r'''#!/usr/bin/python3
import pathlib, sys
lib_path, action, zims = sys.argv[1], sys.argv[2], sys.argv[3:]
assert action == "add" and zims
for z in zims:
    if "corrupt" in pathlib.Path(z).name:
        pathlib.Path(lib_path).write_text("CORRUPT-XML")
        sys.stderr.write(f"Cannot add ZIM {z} to the library.\n")
        sys.exit(1)
text = pathlib.Path(lib_path).read_text()
entries = "".join(f'  <book path="{z}" />\n' for z in zims) + "</library>\n"
text = text.replace("</library>", entries)
pathlib.Path(lib_path).write_text(text)
''')
            mock_manage.chmod(0o755)

            base_env = {
                "PATH": "/usr/bin:/bin",
                "KIWIX_ENV_FILE": str(env_file),
                "KIWIX_MANAGE_BIN": str(mock_manage),
            }

            # 1) Zero ZIM files -> valid empty XML, exit 0
            r0 = subprocess.run([str(helper)], env=base_env, capture_output=True, text=True)
            self.assertEqual(r0.returncode, 0, r0.stderr)
            self.assertIn('<library version="20110515"></library>', lib_xml.read_text())
            self.assertIn("indexed 0 ZIM file(s)", r0.stderr)

            # 2) Valid ZIMs + spaces + subdirectory + corrupt + empty + unreadable + symlinked .zim
            alpha = lib_dir / "alpha.zim"
            alpha.write_bytes(b"valid-alpha")
            (lib_dir / "Wikipedia English 2026 (mini).zim").write_bytes(b"valid-space")
            nested = lib_dir / "sub dir"
            nested.mkdir()
            (nested / "Wiktionary Simple.ZIM").write_bytes(b"valid-nested")
            (lib_dir / "broken corrupt archive.zim").write_bytes(b"bad-bytes")
            (lib_dir / "empty.zim").write_bytes(b"")
            (lib_dir / "not-a-zim.txt").write_text("ignored")
            (lib_dir / "linked.zim").symlink_to(alpha)
            unreadable = lib_dir / "secret_unreadable.zim"
            unreadable.write_bytes(b"no-read-perm")
            unreadable.chmod(0o000)
            try:
                r1 = subprocess.run([str(helper)], env=base_env, capture_output=True, text=True)
                self.assertEqual(r1.returncode, 0, r1.stderr)
                xml_out = lib_xml.read_text()
                self.assertNotIn("CORRUPT-XML", xml_out)
                self.assertIn(f'<book path="{lib_dir}/alpha.zim" />', xml_out)
                self.assertIn(f'<book path="{lib_dir}/Wikipedia English 2026 (mini).zim" />', xml_out)
                self.assertIn(f'<book path="{nested}/Wiktionary Simple.ZIM" />', xml_out)
                self.assertNotIn("broken corrupt archive.zim", xml_out)
                self.assertNotIn("empty.zim", xml_out)
                self.assertNotIn("linked.zim", xml_out)
                self.assertNotIn("not-a-zim.txt", xml_out)
                self.assertIn("linked.zim", r1.stderr)
                if os.geteuid() != 0:
                    self.assertNotIn("secret_unreadable.zim", xml_out)
                    self.assertIn("indexed 3 ZIM file(s)", r1.stderr)
                    self.assertIn("4 skipped", r1.stderr)
            finally:
                unreadable.chmod(0o644)

            # 3) Duplicate KIWIX_LIBRARY_DIR lines in kiwix.env: LAST line wins (matches installer & systemd)
            second_dir = fx.root / "mnt/media/zim"
            (second_dir / "second.zim").write_bytes(b"valid-second")
            env_file.write_text(f"KIWIX_LIBRARY_DIR={lib_dir}\nKIWIX_LIBRARY_DIR={second_dir}\n")
            r_dup = subprocess.run([str(helper)], env=base_env, capture_output=True, text=True)
            self.assertEqual(r_dup.returncode, 0, r_dup.stderr)
            self.assertIn(f'<book path="{second_dir}/second.zim" />', lib_xml.read_text())
            self.assertNotIn("alpha.zim", lib_xml.read_text())

            # 4) Unavailable library dir -> still succeeds with empty XML instead of failing service
            r2 = subprocess.run(
                [str(helper)],
                env={**base_env, "KIWIX_LIBRARY_DIR": str(fx.root / "mnt/unmounted")},
                capture_output=True, text=True,
            )
            self.assertEqual(r2.returncode, 0, r2.stderr)
            self.assertIn('<library version="20110515"></library>', lib_xml.read_text())

    def test_readiness_failure_rolls_back_fresh_and_upgrade(self):
        # Fresh install readiness failure -> no lock, no binaries, unit removed, no empty backup shell
        with KiwixFixture(version="3.8.2") as fx:
            res = fx.run_install(failure="readiness")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "etc/systemd/system/af-kiwix.service").exists())
            self.assertEqual(list((fx.root / "opt").glob("kiwix.af-backup.*")), [])

        # Upgrade readiness failure -> restores previous 3.8.1 binaries, receipt, unit port, library.xml, and service
        with KiwixFixture(version="3.8.1") as fx:
            r_init = fx.run_install({"AF_APP_PORT": "8500"})
            self.assertEqual(r_init.returncode, 0, r_init.stdout + r_init.stderr)
            self.assertIn("3.8.1", (fx.root / "opt/kiwix/kiwix-serve").read_text())
            (fx.root / "var/lib/kiwix/zim/my-wiki.zim").write_bytes(b"ZIM-DATA")
            (fx.root / "var/lib/kiwix/library.xml").write_text("<library><book id='kept'/></library>\n")

            fx.version = "3.8.2"
            fx.build_artifacts("3.8.2")
            r_fail = fx.run_install({"AF_PACKAGE_ACTION": "update", "AF_APP_PORT": "8510"}, failure="readiness")
            self.assertNotEqual(r_fail.returncode, 0)

            # Previous 3.8.1 runtime, receipt, restored unit port, library.xml, and ZIM preserved
            self.assertEqual((fx.root / "opt/kiwix/.af-version").read_text().strip(), "3.8.1")
            self.assertIn("3.8.1", (fx.root / "opt/kiwix/kiwix-serve").read_text())
            restored_unit = (fx.root / "etc/systemd/system/af-kiwix.service").read_text()
            self.assertIn("--address=127.0.0.1 --port=8500 ", restored_unit)
            self.assertNotIn("--port=8510", restored_unit)
            self.assertIn("<book id='kept'/>", (fx.root / "var/lib/kiwix/library.xml").read_text())
            self.assertEqual((fx.root / "var/lib/kiwix/zim/my-wiki.zim").read_bytes(), b"ZIM-DATA")
            # Backup directories must snapshot ONLY kiwix.env (data-0 on upgrade), NOT library.xml (no data-1) and NOT ZIMs
            backups = list((fx.root / "opt").glob("kiwix.af-backup.*"))
            self.assertTrue(backups)
            upgrade_backups = [b for b in backups if (b / "app").exists()]
            self.assertTrue(upgrade_backups, f"Expected an upgrade backup with app/ in {backups}")
            for b in backups:
                self.assertEqual(list(b.rglob("*.zim")), [], f"Backup unexpectedly copied ZIM files: {b}")
                self.assertFalse((b / "data-1").exists(), f"library.xml must not be snapshotted in {b}/data-1")
                recovery = json.loads((b / "recovery.json").read_text())
                self.assertEqual(recovery["state_paths"], [str(fx.root / "etc/kiwix/kiwix.env")])
            for b in upgrade_backups:
                self.assertTrue((b / "data-0").is_file(), f"Expected kiwix.env backup in {b}/data-0")
            # Previous service restarted on rollback
            self.assertTrue((fx.root / "systemd-state/af-kiwix.active").exists())

    def test_downgrade_refused_before_mutation(self):
        with KiwixFixture(version="3.8.2") as fx:
            self.assertEqual(fx.run_install().returncode, 0)
            fx.version = "3.7.0"
            fx.build_artifacts("3.7.0")
            res = fx.run_install({"AF_TARGET_VERSION": "3.7.0"})
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("downgrade", out.lower())
            self.assertEqual((fx.root / "opt/kiwix/.af-version").read_text().strip(), "3.8.2")
            self.assertIn("3.8.2", (fx.root / "opt/kiwix/kiwix-serve").read_text())

    def test_purge_preserves_mount_points_and_completes_teardown(self):
        # 1) /var/lib/kiwix/zim is a mount point: leave zim + contents intact, remove library.xml,
        #    unit, binaries, /etc/kiwix, user, and lock, and exit 0.
        with KiwixFixture(version="3.8.2") as fx:
            self.assertEqual(fx.run_install().returncode, 0)
            zim_mount = fx.root / "var/lib/kiwix/zim"
            precious = zim_mount / "wikipedia_maxi.zim"
            precious.write_bytes(b"MOUNTED-ZIM-BYTES")
            fx.mountpoints = [str(zim_mount)]

            res = fx.run_remove({"DELETE_DATA": "true"})
            out = res.stdout + res.stderr
            self.assertEqual(res.returncode, 0, out)
            self.assertIn("Leaving mount point", out)
            self.assertIn(str(zim_mount), out)
            self.assertTrue(zim_mount.is_dir())
            self.assertEqual(precious.read_bytes(), b"MOUNTED-ZIM-BYTES")
            self.assertFalse((fx.root / "var/lib/kiwix/library.xml").exists())
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "etc/systemd/system/af-kiwix.service").exists())
            self.assertFalse((fx.root / "etc/kiwix").exists())
            self.assertFalse((fx.root / "users/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

        # 2) /var/lib/kiwix itself is a mount point: never descend into it, leave all its contents intact,
        #    and finish removing unit, binaries, /etc/kiwix, user, and lock.
        with KiwixFixture(version="3.8.2") as fx:
            self.assertEqual(fx.run_install().returncode, 0)
            state_mount = fx.root / "var/lib/kiwix"
            precious = state_mount / "zim/wikipedia_maxi.zim"
            precious.write_bytes(b"MOUNTED-STATE-ZIM")
            fx.mountpoints = [str(state_mount)]

            res = fx.run_remove({"DELETE_DATA": "true"})
            out = res.stdout + res.stderr
            self.assertEqual(res.returncode, 0, out)
            self.assertIn("Leaving mount point", out)
            self.assertIn(str(state_mount), out)
            self.assertTrue((state_mount / "library.xml").is_file())
            self.assertEqual(precious.read_bytes(), b"MOUNTED-STATE-ZIM")
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "etc/systemd/system/af-kiwix.service").exists())
            self.assertFalse((fx.root / "etc/kiwix").exists())
            self.assertFalse((fx.root / "users/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

        # 3) Nested mount point /var/lib/kiwix/zim/usb-drive: preserve mounted subtree, remove siblings, finish purge.
        with KiwixFixture(version="3.8.2") as fx:
            self.assertEqual(fx.run_install().returncode, 0)
            usb_mount = fx.root / "var/lib/kiwix/zim/usb-drive"
            usb_mount.mkdir(parents=True, exist_ok=True)
            usb_zim = usb_mount / "usb.zim"
            usb_zim.write_bytes(b"USB-ZIM")
            local_zim = fx.root / "var/lib/kiwix/zim/local.zim"
            local_zim.write_bytes(b"LOCAL-ZIM")
            fx.mountpoints = [str(usb_mount)]

            res = fx.run_remove({"DELETE_DATA": "true"})
            out = res.stdout + res.stderr
            self.assertEqual(res.returncode, 0, out)
            self.assertIn("Leaving mount point", out)
            self.assertIn(str(usb_mount), out)
            self.assertEqual(usb_zim.read_bytes(), b"USB-ZIM")
            self.assertFalse(local_zim.exists())
            self.assertFalse((fx.root / "var/lib/kiwix/library.xml").exists())
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "etc/kiwix").exists())
            self.assertFalse((fx.root / "users/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())

    def test_root_ownership_branches_simulated(self):
        # Simulate os.geteuid() == 0 inside python3 invocations so the root-only
        # pwd/grp lookup + os.fchown branches in installpackage-kiwix are exercised
        # and verified on fresh install (applied) and update (existing dirs preserved).
        with KiwixFixture(version="3.8.1") as fx:
            fchown_log = fx.root / "fchown.jsonl"
            py_shim = fx.root / "mock-bin" / "python3"
            py_shim.write_text(
                f"#!{sys.executable}\n"
                "import grp, json, os, pwd, sys, types\n"
                f"REAL_PY = {sys.executable!r}\n"
                f"LOG_PATH = {str(fchown_log)!r}\n"
                "args = sys.argv[1:]\n"
                "if '-' in args and '-c' not in args:\n"
                "    dash = args.index('-')\n"
                "    code = sys.stdin.read()\n"
                "    sys.argv = ['-'] + args[dash + 1:]\n"
                "    orig_getpwnam = pwd.getpwnam\n"
                "    orig_getgrnam = grp.getgrnam\n"
                "    def fake_getpwnam(name):\n"
                "        if name == 'kiwix':\n"
                "            return types.SimpleNamespace(pw_uid=999, pw_gid=998)\n"
                "        return orig_getpwnam(name)\n"
                "    def fake_getgrnam(name):\n"
                "        if name == 'kiwix':\n"
                "            return types.SimpleNamespace(gr_gid=998)\n"
                "        return orig_getgrnam(name)\n"
                "    def fake_fchown(fd, uid, gid):\n"
                "        try:\n"
                "            target = os.readlink(f'/proc/self/fd/{fd}')\n"
                "        except OSError:\n"
                "            target = f'<fd:{fd}>'\n"
                "        with open(LOG_PATH, 'a', encoding='utf-8') as fh:\n"
                "            fh.write(json.dumps({'path': target, 'uid': uid, 'gid': gid}) + '\\n')\n"
                "    os.geteuid = lambda: 0\n"
                "    pwd.getpwnam = fake_getpwnam\n"
                "    grp.getgrnam = fake_getgrnam\n"
                "    os.chown = lambda *a, **kw: None\n"
                "    os.fchown = fake_fchown\n"
                "    exec(compile(code, '<stdin>', 'exec'), {'__name__': '__main__'})\n"
                "else:\n"
                "    os.execv(REAL_PY, [REAL_PY, *args])\n"
            )
            py_shim.chmod(0o755)

            r1 = fx.run_install()
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            records = [json.loads(line) for line in fchown_log.read_text().splitlines() if line.strip()]
            by_path = {(rec["path"], rec["uid"], rec["gid"]) for rec in records}

            self.assertIn((str(fx.root / "var/lib/kiwix"), 999, 998), by_path)
            self.assertIn((str(fx.root / "etc/kiwix"), 0, 998), by_path)
            self.assertIn((str(fx.root / "var/lib/kiwix/zim"), 0, 998), by_path)
            self.assertIn((str(fx.root / "var/lib/kiwix/library.xml"), 999, 998), by_path)
            self.assertTrue(
                any(
                    rec["path"].startswith(str(fx.root / "etc/kiwix/.af-config."))
                    and rec["uid"] == 0 and rec["gid"] == 998
                    for rec in records
                ),
                records,
            )
            # No root temp file was ever fchowned inside kiwix-owned /var/lib/kiwix
            self.assertFalse(
                any(
                    rec["path"].startswith(f"{fx.root}/var/lib/kiwix/.")
                    for rec in records
                ),
                records,
            )

            # On update, existing directories and library.xml are NOT fchowned again.
            fchown_log.write_text("")
            fx.version = "3.8.2"
            fx.build_artifacts("3.8.2")
            r2 = fx.run_install({"AF_PACKAGE_ACTION": "update"})
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            records2 = [json.loads(line) for line in fchown_log.read_text().splitlines() if line.strip()]
            touched_paths = {rec["path"] for rec in records2}
            self.assertNotIn(str(fx.root / "var/lib/kiwix"), touched_paths)
            self.assertNotIn(str(fx.root / "var/lib/kiwix/zim"), touched_paths)
            self.assertNotIn(str(fx.root / "var/lib/kiwix/library.xml"), touched_paths)
            self.assertNotIn(str(fx.root / "etc/kiwix"), touched_paths)

    def test_stage_archive_early_failure_cleans_up_staging_artifacts(self):
        # 1) Failure before stage_app_archive installs its EXIT trap (pre-existing pending backup).
        with KiwixFixture(version="3.8.2") as fx:
            pending_backup = fx.root / "opt/kiwix.af-backup.123456"
            pending_backup.mkdir(parents=True, exist_ok=True)
            (pending_backup / ".af-archive-owner").write_text("af-kiwix\n")
            (pending_backup / ".af-archive-pending").touch()

            res = fx.run_install()
            out = res.stdout + res.stderr
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("interrupted application update", out)
            self.assertEqual(list((fx.root / "var/tmp").glob("kiwix-stage-*")), [])
            self.assertEqual(list((fx.root / "var/tmp").glob("kiwix-extract-*")), [])
            self.assertEqual(list((fx.root / "var/tmp").glob("kiwix-*.tar.gz")), [])

        # 2) Failure AFTER stage_app_archive replaces the EXIT trap (before activation/cleanup):
        #    rollback_app_archive_update's `rm -f "$AF_ARCHIVE_ARCHIVE"` must remove the staged archive.
        with KiwixFixture(version="3.8.2") as fx:
            (fx.root / "systemd-state/af-kiwix.active").touch()
            res = fx.run_install(failure="stop")
            self.assertNotEqual(res.returncode, 0)
            self.assertEqual(list((fx.root / "var/tmp").glob("kiwix-stage-*")), [])
            self.assertEqual(list((fx.root / "var/tmp").glob("kiwix-extract-*")), [])
            self.assertEqual(list((fx.root / "var/tmp").glob("kiwix-*.tar.gz")), [])

    def test_streaming_byte_cap_aborts_unannounced_oversize_transfers(self):
        for mode in ("token", "index", "sidecar-sha256", "tarball"):
            with self.subTest(oversize_mode=mode):
                with KiwixFixture(version="3.8.2", oversize_mode=mode) as fx:
                    res = fx.run_install()
                    out = res.stdout + res.stderr
                    self.assertNotEqual(res.returncode, 0, f"Expected oversize {mode} to fail closed")
                    self.assertIn("exceeded maximum allowed size", out)
                    self.assertFalse((fx.root / "opt/kiwix").exists())
                    self.assertFalse((fx.root / "install/.kiwix.lock").exists())
                    self.assertEqual(list((fx.root / "var/tmp").glob("kiwix-*")), [])

    def test_retained_uninstall_vs_purge_never_touches_external_library_dir_or_home(self):
        with KiwixFixture(version="3.8.2") as fx:
            ext_dir = fx.root / "mnt/media/zim"
            ext_zim = ext_dir / "wikipedia_all_maxi.zim"
            ext_zim.write_bytes(b"PRECIOUS-EXTERNAL-ZIM")

            # Unrelated /home/kiwix directory must not be purged because user has --home-dir /var/lib/kiwix
            unrelated_home = fx.root / "home/kiwix"
            unrelated_home.mkdir(parents=True, exist_ok=True)
            (unrelated_home / "keep.txt").write_text("unrelated\n")

            res = fx.run_install({"AF_KIWIX_LIBRARY_DIR": str(ext_dir)})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            local_zim = fx.root / "var/lib/kiwix/zim/local.zim"
            local_zim.parent.mkdir(parents=True, exist_ok=True)
            local_zim.write_bytes(b"LOCAL-ZIM")

            # 1) Default retained uninstall (DELETE_DATA=false)
            r_un = fx.run_remove({"DELETE_DATA": "false"})
            self.assertEqual(r_un.returncode, 0, r_un.stdout + r_un.stderr)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "etc/systemd/system/af-kiwix.service").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())
            self.assertTrue(local_zim.is_file())
            self.assertTrue((fx.root / "etc/kiwix/kiwix.env").is_file())
            self.assertTrue(ext_zim.is_file())
            self.assertTrue((fx.root / "users/kiwix").exists())

            # Reinstall after retained uninstall preserves external library dir
            r_re = fx.run_install()
            self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)
            self.assertIn(f"KIWIX_LIBRARY_DIR={ext_dir}\n", (fx.root / "etc/kiwix/kiwix.env").read_text())

            # 2) Explicit purge (DELETE_DATA=true)
            r_purge = fx.run_remove({"DELETE_DATA": "true"})
            self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
            self.assertFalse((fx.root / "opt/kiwix").exists())
            self.assertFalse((fx.root / "var/lib/kiwix").exists())
            self.assertFalse((fx.root / "etc/kiwix").exists())
            self.assertFalse((fx.root / "install/.kiwix.lock").exists())
            self.assertFalse((fx.root / "users/kiwix").exists())
            self.assertEqual(list((fx.root / "opt").glob("kiwix.af-backup.*")), [])
            # CRITICAL: External operator-provided library dir and unrelated /home/kiwix untouched!
            self.assertTrue(ext_dir.is_dir())
            self.assertEqual(ext_zim.read_bytes(), b"PRECIOUS-EXTERNAL-ZIM")
            self.assertTrue((unrelated_home / "keep.txt").is_file())

class KiwixCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "kiwix")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
