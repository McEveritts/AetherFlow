#!/usr/bin/env python3
"""Lifecycle and security regression tests for the native code-server marketplace package."""
import base64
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


MOCK_HOST_CMD = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys

DEFAULT_ROOT = '__TEST_ROOT__'
REAL_PYTHON3 = '__REAL_PYTHON3__'
REAL_DF = '__REAL_DF__'
REAL_DU = '__REAL_DU__'
root = Path(os.environ.get('TEST_ROOT') or DEFAULT_ROOT)
env_file = root / '.af-test-env.json'
snap = json.loads(env_file.read_text()) if env_file.exists() else {}


def cfg(key, default=''):
    return os.environ.get(key, snap.get(key, default))


command = Path(sys.argv[0]).name
args = sys.argv[1:]
failure = cfg('TEST_FAILURE', '')
version = cfg('TEST_VERSION', '4.151.0')
arch = cfg('TEST_ARCH', 'amd64')
cs_arch = {'amd64': 'amd64', 'arm64': 'arm64'}.get(arch, 'amd64')

if command == 'python3':
    os.execv(REAL_PYTHON3, [REAL_PYTHON3, *args])

with (root / 'commands.jsonl').open('a') as log:
    log.write(json.dumps({'cmd': command, 'args': args}) + '\n')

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
            print(f'{args[1]}:x:999:999::/var/lib/code-server:/usr/sbin/nologin')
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
elif command == 'df':
    df_avail = cfg('TEST_DF_AVAIL_KB', '')
    df_target = cfg('TEST_DF_TARGET', '')
    path_arg = next((a for a in reversed(args) if not a.startswith('-')), '')
    match_target = (
        not df_target
        or (df_target == 'scratch' and ('scratch' in path_arg or path_arg.endswith('/tmp') or '/tmp/' in path_arg))
        or (df_target == 'opt' and (path_arg.endswith('/opt') or '/opt/' in path_arg))
    )
    if df_avail and match_target:
        if '-PT' in args:
            print('Filesystem Type 1024-blocks Used Available Capacity Mounted on')
            print(f'/dev/mock ext4 2097152 0 {df_avail} 1% /')
        elif '-Pk' in args:
            print('Filesystem 1024-blocks Used Available Capacity Mounted on')
            print(f'/dev/mock 2097152 0 {df_avail} 1% /')
        elif '-Pi' in args:
            print('Filesystem Inodes IUsed IFree IUse% Mounted on')
            print('/dev/mock 100000 1000 99000 1% /')
        else:
            os.execv(REAL_DF, [REAL_DF, *args])
        sys.exit(0)
    os.execv(REAL_DF, [REAL_DF, *args])
elif command == 'du':
    du_data_kb = cfg('TEST_DU_DATA_KB', '')
    path_arg = next((a for a in reversed(args) if not a.startswith('-')), '')
    if du_data_kb and path_arg.endswith('/var/lib/code-server/data'):
        print(f'{du_data_kb}\t{path_arg}')
        sys.exit(0)
    os.execv(REAL_DU, [REAL_DU, *args])
elif command == 'runuser':
    # Expect: env -i PATH=... HOME=/nonexistent runuser -u <user> -- <cmd> [cmd_args...]
    if len(args) < 4 or args[0] != '-u' or args[2] != '--':
        sys.stderr.write(f'Mock runuser: unexpected invocation: {args}\n')
        sys.exit(2)
    target_user = args[1]
    if not (root / 'users' / target_user).exists():
        sys.stderr.write(f'Mock runuser: user does not exist: {target_user}\n')
        sys.exit(1)
    rest = args[3:]
    if not rest:
        sys.stderr.write('Mock runuser: missing command\n')
        sys.exit(2)

    caller_cwd = os.getcwd()
    caller_env = dict(os.environ)
    # util-linux runuser resets HOME from passwd unless -m/-p is given.
    caller_env['HOME'] = str(root / 'var/lib/code-server')
    with (root / 'runuser-invocations.jsonl').open('a') as rlog:
        rlog.write(json.dumps({
            'user': target_user,
            'cwd': caller_cwd,
            'home': caller_env.get('HOME', ''),
            'env_keys': sorted(caller_env.keys()),
            'args': args,
        }) + '\n')

    # Verify every path passed to the unprivileged service user (including inherited cwd!)
    # is NOT under scratch and IS reachable/traversable by target_user (not a 0700 root dir).
    scratch_root = (root / 'tmp/scratch').resolve()
    state_root = (root / 'var/lib/code-server').resolve()
    root_resolved = root.resolve()

    def check_reachable(raw_path, need_exec=False):
        p = Path(raw_path)
        if not p.is_absolute():
            return
        try:
            rp = p.resolve()
        except OSError as exc:
            sys.stderr.write(f'Mock runuser: unresolvable path {raw_path}: {exc}\n')
            sys.exit(13)
        if rp == scratch_root or scratch_root in rp.parents:
            sys.stderr.write(f'Mock runuser: path under root-only scratch dir: {raw_path}\n')
            sys.exit(13)
        if rp != root_resolved and root_resolved not in rp.parents:
            st = os.stat(rp)
            mode = stat.S_IMODE(st.st_mode)
            if stat.S_ISDIR(st.st_mode) and not (mode & 0o005):
                sys.stderr.write(f'Mock runuser: external dir not traversable by {target_user}: {rp} ({oct(mode)})\n')
                sys.exit(13)
            return
        # Walk every component under root_resolved
        cur = root_resolved
        rel_parts = rp.relative_to(root_resolved).parts
        for idx, part in enumerate(rel_parts):
            cur = cur / part
            st = os.stat(cur)
            mode = stat.S_IMODE(st.st_mode)
            owned_by_service = (cur == state_root or state_root in cur.parents)
            is_last = (idx == len(rel_parts) - 1)
            if stat.S_ISDIR(st.st_mode):
                ok = bool(mode & 0o500) if owned_by_service else bool(mode & 0o005)
                if not ok:
                    sys.stderr.write(f'Mock runuser: dir not traversable by {target_user}: {cur} ({oct(mode)})\n')
                    sys.exit(13)
            elif is_last:
                req = (0o500 if owned_by_service else 0o005) if need_exec else (0o400 if owned_by_service else 0o004)
                if (mode & req) != req:
                    sys.stderr.write(f'Mock runuser: file not accessible by {target_user}: {cur} ({oct(mode)})\n')
                    sys.exit(13)

    check_reachable(caller_cwd, need_exec=False)
    home_val = caller_env.get('HOME', '')
    if home_val and home_val != '/nonexistent':
        check_reachable(home_val, need_exec=False)
    check_reachable(rest[0], need_exec=True)
    for item in rest[1:]:
        if item.startswith(str(root)):
            check_reachable(item, need_exec=False)

    proc = subprocess.run(rest, env=caller_env, stdin=sys.stdin, stdout=sys.stdout, stderr=sys.stderr)
    sys.exit(proc.returncode)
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
    elif sub == 'stop':
        if failure == 'stop' and unit_key == 'af-code-server':
            sys.exit(1)
        active_file.unlink(missing_ok=True)
        # TOCTOU test hook: simulate IDE user planting symlinks after initial validate_config_paths
        plant = cfg('TEST_PLANT_SYMLINK_AFTER_VALIDATE', '')
        sym_target = cfg('TEST_SYMLINK_TARGET', '')
        marker = root / '.toctou-planted'
        if plant and sym_target and not marker.exists() and unit_key == 'af-code-server':
            marker.touch()
            targets = []
            if plant in ('local', 'both'):
                targets.append(root / 'var/lib/code-server/.local')
            if plant in ('workspace', 'both'):
                targets.append(root / 'var/lib/code-server/workspace')
            for link_path in targets:
                if link_path.is_symlink() or link_path.is_file():
                    link_path.unlink()
                elif link_path.is_dir():
                    shutil.rmtree(link_path)
                os.symlink(sym_target, link_path)
    elif sub in ('start', 'restart'):
        if sub == 'restart' and failure == 'restart':
            sys.exit(1)
        if sub == 'restart' and cfg('TEST_MUTATE_DATA_ON_START', '') == '1':
            # Simulate the NEW release (4.151.0) modifying user-data-dir and extensions.json before readiness fails
            entry_js = root / 'opt/code-server/out/node/entry.js'
            if entry_js.is_file() and '4.151.0' in entry_js.read_text():
                data_settings = root / 'var/lib/code-server/data/User/settings.json'
                data_settings.parent.mkdir(parents=True, exist_ok=True)
                data_settings.write_text('{"corrupted_by_new_release": true}\n')
                ext_json = root / 'var/lib/code-server/extensions/extensions.json'
                if ext_json.parent.is_dir():
                    ext_json.write_text('[{"corrupted_by_new_release": true}]\n')
        active_file.touch()
    elif sub == 'reset-failed':
        pass
elif command == 'curl':
    for idx, arg in enumerate(args):
        if arg in ('-K', '--config') and idx + 1 < len(args) and args[idx + 1] == '-':
            sys.stdin.read()
        elif arg in ('-K-', '--config=-'):
            sys.stdin.read()
    target = None
    for opt in ('-o', '--output'):
        if opt in args:
            target = args[args.index(opt) + 1]
    url = next((a for a in args if a.startswith('http://') or a.startswith('https://')), '')
    write_out = args[args.index('-w') + 1] if '-w' in args else ''

    # Readiness probe
    if '127.0.0.1' in url or '[::1]' in url:
        lock_existed = (root / 'install/.code-server.lock').exists()
        with (root / 'readiness-probes.jsonl').open('a') as f:
            f.write(json.dumps({'url': url, 'lock_existed': lock_existed}) + '\n')
        if failure == 'readiness':
            sys.exit(22)
        if not (root / 'systemd-state/af-code-server.active').exists():
            sys.exit(7)
        if write_out == '%{http_code}':
            print('200')
        else:
            print(json.dumps({'status': 'alive', 'lastHeartbeat': 1700000000000}))
        sys.exit(0)

    # github_latest_tag redirect probe
    if url == 'https://github.com/coder/code-server/releases/latest' and '%{url_effective}' in write_out:
        print(f'https://github.com/coder/code-server/releases/tag/v{version}')
        sys.exit(0)

    # GitHub Releases API
    if url.startswith('https://api.github.com/repos/coder/code-server/releases/'):
        tag = f'v{version}'
        if '/releases/tags/' in url:
            tag = url.rsplit('/releases/tags/', 1)[1].split('?', 1)[0]
        clean_ver = tag[1:] if tag.startswith(('v', 'V')) else tag
        asset_name = f'code-server-{clean_ver}-linux-{cs_arch}.tar.gz'
        archive_path = root / f'releases/{asset_name}'
        if not archive_path.is_file():
            archive_path = root / 'releases/release.tar.gz'
        digest_mode = cfg('TEST_DIGEST_MODE', 'release_json')
        digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
        asset = {
            'name': asset_name,
            'browser_download_url': f'https://github.com/coder/code-server/releases/download/{tag}/{asset_name}',
        }
        if digest_mode == 'release_json':
            asset['digest'] = 'sha256:' + digest
        elif digest_mode == 'bad_release_json':
            asset['digest'] = 'sha256:' + ('0' * 64)
        payload = {'tag_name': tag, 'assets': [asset]}
        if cfg('TEST_LARGE_RELEASE_JSON', '') == '1':
            # Exceed 140 KB (and Linux MAX_ARG_STRLEN 128 KiB) to catch accidental export RELEASE_JSON
            payload['body'] = 'R' * 155000
        print(json.dumps(payload))
        sys.exit(0)

    # Download targets
    if target and target != '/dev/null':
        bare = url.split('?', 1)[0]
        fname = bare.rsplit('/', 1)[-1]
        if bare.endswith(('.sha256', '.sha256sum')) or fname in ('checksums.txt', 'sha256sums.txt', 'SHA256SUMS', 'SHA256SUMS.txt'):
            sys.exit(22)
        if failure == 'download':
            sys.exit(22)
        archive_path = root / f'releases/{fname}'
        if not archive_path.is_file():
            archive_path = root / 'releases/release.tar.gz'
        Path(target).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(archive_path, target)
        sys.exit(0)
    sys.exit(22)
else:
    raise RuntimeError(f'Unexpected mock command: {command} {args}')
'''


MOCK_BUNDLED_NODE = r'''#!/usr/bin/python3
import base64
import hashlib
import json
import os
from pathlib import Path
import sys

ROOT = Path('__TEST_ROOT__')
VERSION = '__BIN_VERSION__'
env_file = ROOT / '.af-test-env.json'
snap = json.loads(env_file.read_text()) if env_file.exists() else {}
mode = os.environ.get('TEST_NODE_HASH_MODE', snap.get('TEST_NODE_HASH_MODE', 'argon2'))

args = sys.argv[1:]
pw = sys.stdin.read()
with (ROOT / 'node-invocations.jsonl').open('a') as f:
    f.write(json.dumps({
        'args': args,
        'stdin_len': len(pw),
        'version': VERSION,
        'mode': mode,
        'cwd': os.getcwd(),
        'home': os.environ.get('HOME', ''),
        'env_keys': sorted(os.environ.keys()),
    }) + '\n')

if mode == 'fail':
    sys.exit(1)

if not pw:
    sys.exit(1)

# Deterministic PHC-formatted argon2id hash for testing (password read exclusively from stdin)
salt_b64 = base64.b64encode(b'aetherflow-salt!').decode('ascii').rstrip('=')
digest_b64 = base64.b64encode(hashlib.sha256(pw.encode('utf-8')).digest()).decode('ascii').rstrip('=')
# argon2 0.45.1 (the version this fixture ships) orders parameters m,p,t.
print(f'$argon2id$v=19$m=65536,p=4,t=3${salt_b64}${digest_b64}')
'''


MOCK_CODE_SERVER_LAUNCHER = r'''#!/bin/sh
echo "code-server __BIN_VERSION__"
'''


_CACHED_COMMON_HELPERS = None


def _get_common_helpers_source():
    global _CACHED_COMMON_HELPERS
    if _CACHED_COMMON_HELPERS is None:
        source = read_common_sh_source()
        names = re.findall(r'(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$', source)
        _CACHED_COMMON_HELPERS = common_functions(*(n for n in names if n != 'seed_jellyfin_master_user'))
    return _CACHED_COMMON_HELPERS


class CodeServerFixture:
    """Isolated temp-root fixture using real AetherFlow common.sh helpers and mocked host binaries."""

    def __init__(self):
        self.temp = tempfile.TemporaryDirectory(prefix='af-code-server-test-', dir='/var/tmp')
        self.root = Path(self.temp.name)
        for rel in (
            'mock-bin', 'opt/AetherFlow/packages', 'etc/systemd/system',
            'var/log/aetherflow', 'var/lib', 'var/backups', 'usr/local/bin',
            'install', 'tmp', 'releases', 'users', 'systemd-state', 'root',
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        # Simulate root's 0700 home directory as caller cwd so inherited-cwd bugs are caught immediately.
        (self.root / 'root').chmod(0o700)

        real_df = shutil.which('df') or '/usr/bin/df'
        real_du = shutil.which('du') or '/usr/bin/du'
        rendered_host = (
            MOCK_HOST_CMD
            .replace('__TEST_ROOT__', str(self.root))
            .replace('__REAL_PYTHON3__', sys.executable)
            .replace('__REAL_DF__', real_df)
            .replace('__REAL_DU__', real_du)
            .replace('__TESTS_DIR__', str(ROOT / 'tests'))
        )
        for name in (
            'apt-get', 'chown', 'useradd', 'usermod', 'userdel', 'groupdel',
            'id', 'getent', 'dpkg', 'df', 'du', 'runuser', 'install', 'systemctl', 'curl',
        ):
            p = self.root / 'mock-bin' / name
            p.write_text(rendered_host)
            p.chmod(0o755)
        sleep_shim = self.root / 'mock-bin' / 'sleep'
        sleep_shim.write_text('#!/bin/sh\nexit 0\n')
        sleep_shim.chmod(0o755)
        os.symlink(sys.executable, self.root / 'mock-bin' / 'python3')
        # The installer calls /usr/bin/env by absolute path (rewritten under the test root).
        (self.root / 'usr/bin').mkdir(parents=True, exist_ok=True)
        if not (self.root / 'usr/bin/env').exists():
            os.symlink(shutil.which('env') or '/usr/bin/env', self.root / 'usr/bin/env')

        helpers = self.rewrite(_get_common_helpers_source())
        overrides = r'''
set -euo pipefail
LOCK_DIR="$TEST_ROOT/install"
: "${AF_TEST_DISABLE_DETACHED_HELPERS:=1}"
: "${AF_CERTBOT_SYNC_BIN:=$TEST_ROOT/usr/local/bin/af-certbot-sync}"
export AF_TEST_DISABLE_DETACHED_HELPERS AF_CERTBOT_SYNC_BIN
require_root() { :; }
load_master_credentials() { :; }
'''
        (self.root / 'opt/AetherFlow/packages/common.sh').write_text(helpers + overrides)
        (self.root / 'packages').mkdir(parents=True, exist_ok=True)
        (self.root / 'packages/common.sh').write_text(helpers + overrides)

        self.build_release('4.151.0', arch='amd64', wrapped=True)
        self.build_release('4.150.0', arch='amd64', wrapped=True)

    def close(self):
        self.temp.cleanup()

    def rewrite(self, text):
        prefixes = ('/usr/local', '/usr/bin', '/usr/sbin', '/usr/share', '/usr/lib',
                    '/opt', '/var', '/etc', '/srv', '/mnt', '/install', '/tmp', '/run', '/home', '/root')
        pattern = re.compile(r'(?<![\w/.-])(' + '|'.join(re.escape(p) for p in prefixes) + r')(?=/|[^\w.-]|$)')
        return pattern.sub(lambda m: str(self.root) + m.group(0), text)

    def build_release(self, version, arch='amd64', wrapped=True, include_node=True, extra_symlinks=None):
        asset_name = f'code-server-{version}-linux-{arch}.tar.gz'
        launcher_src = MOCK_CODE_SERVER_LAUNCHER.replace('__BIN_VERSION__', version).encode('utf-8')
        node_src = (
            MOCK_BUNDLED_NODE
            .replace('__BIN_VERSION__', version)
            .replace('__TEST_ROOT__', str(self.root))
        ).encode('utf-8')
        prefix = f'code-server-{version}-linux-{arch}/' if wrapped else ''
        tar_path = self.root / 'releases' / asset_name
        with tarfile.open(tar_path, 'w:gz') as tf:
            # Upstream v4.151.0 ships node_modules/argon2 as a real directory (not a pnpm symlink).
            entries = [
                (prefix + 'bin/code-server', launcher_src, 0o755),
                (prefix + 'out/node/entry.js', f'// code-server {version}\n'.encode('utf-8'), 0o644),
                (prefix + 'lib/vscode/product.json', json.dumps({'codeServerVersion': version}).encode('utf-8'), 0o644),
                (prefix + 'package.json', json.dumps({'name': 'code-server', 'version': version}).encode('utf-8'), 0o644),
                (prefix + 'node_modules/argon2/package.json', json.dumps({'name': 'argon2', 'version': '0.45.1'}).encode('utf-8'), 0o644),
                (prefix + 'node_modules/argon2/argon2.js', b'module.exports = {};\n', 0o644),
                (prefix + 'LICENSE', b'MIT\n', 0o644),
            ]
            if include_node:
                entries.append((prefix + 'lib/node', node_src, 0o755))
            for rel, payload, mode in entries:
                ti = tarfile.TarInfo(rel)
                ti.size = len(payload)
                ti.mode = mode
                tf.addfile(ti, io.BytesIO(payload))
            # Realistic intra-archive relative symlink under node_modules/.bin/
            sym = tarfile.TarInfo(prefix + 'node_modules/.bin/code-server-helper')
            sym.type = tarfile.SYMTYPE
            sym.linkname = '../argon2/argon2.js'
            tf.addfile(sym)
            for link_rel, target in (extra_symlinks or ()):
                bad = tarfile.TarInfo(prefix + link_rel)
                bad.type = tarfile.SYMTYPE
                bad.linkname = target
                tf.addfile(bad)
        return tar_path

    def run(self, action='install', **env_overrides):
        if action in ('remove', 'uninstall'):
            src = (ROOT / 'packages/package/remove/removepackage-code-server').read_text()
            script_path = self.root / 'packages/package/remove/removepackage-code-server'
        else:
            src = (ROOT / 'packages/package/install/installpackage-code-server').read_text()
            script_path = self.root / 'packages/package/install/installpackage-code-server'
        script_path.parent.mkdir(parents=True, exist_ok=True)
        script_path.write_text(self.rewrite(src))
        script_path.chmod(0o755)

        env = {
            **os.environ,
            'PATH': f"{self.root / 'mock-bin'}:/usr/bin:/bin",
            'TEST_ROOT': str(self.root),
            'TEST_VERSION': '4.151.0',
            'TEST_ARCH': 'amd64',
            'TEST_DIGEST_MODE': 'release_json',
            'TEST_FAILURE': '',
            'TEST_NODE_HASH_MODE': 'argon2',
            'TEST_MUTATE_DATA_ON_START': '',
            'TEST_LARGE_RELEASE_JSON': '',
            'TEST_DF_AVAIL_KB': '',
            'TEST_DF_TARGET': '',
            'TEST_DU_DATA_KB': '',
            'TEST_PLANT_SYMLINK_AFTER_VALIDATE': '',
            'TEST_SYMLINK_TARGET': '',
            'MASTER_USER': 'admin',
            'MASTER_PASS': 'initial-master-secret-123',
            'AF_PACKAGE_ACTION': action,
            'AF_KEEP_EXISTING_SECRETS': '1' if action in ('update', 'reinstall') else '0',
            'AF_CONFIG_PASS': '',
            'AF_APP_PORT': '8407',
            'AF_JOB_SCRATCH_ROOT': str(self.root / 'tmp/scratch'),
            'TMPDIR': str(self.root / 'tmp'),
            'HOME': str(self.root / 'home'),
            'DELETE_DATA': 'false',
        }
        env.update(env_overrides)
        env = {k: v for k, v in env.items() if v is not None}
        (self.root / '.af-test-env.json').write_text(
            json.dumps({k: v for k, v in env.items() if k.startswith('TEST_')})
        )
        return subprocess.run(
            ['/bin/bash', str(script_path)],
            cwd=str(self.root / 'root'),
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=120,
        )


@unittest.skipUnless(os.name == 'posix' and shutil.which('bash'), 'Requires Linux Bash')
class CodeServerInstallerTests(unittest.TestCase):
    def setUp(self):
        self.fx = CodeServerFixture()
        self.addCleanup(self.fx.close)

    def test_fresh_install_config_argon2_hardening_and_lock_after_readiness(self):
        res = self.fx.run('install', AF_APP_PORT='8415')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones 0..100
        self.assertIn('[PROGRESS:10]', res.stdout)
        self.assertIn('[PROGRESS:100]', res.stdout)

        # Extracted tree: node_modules/argon2 is a real dir, intra-archive .bin symlink preserved, readable perms
        launcher = self.fx.root / 'opt/code-server/bin/code-server'
        bundled_node = self.fx.root / 'opt/code-server/lib/node'
        entry_js = self.fx.root / 'opt/code-server/out/node/entry.js'
        argon2_dir = self.fx.root / 'opt/code-server/node_modules/argon2'
        bin_sym = self.fx.root / 'opt/code-server/node_modules/.bin/code-server-helper'
        self.assertTrue(launcher.is_file())
        self.assertEqual(launcher.stat().st_mode & 0o777, 0o755)
        self.assertTrue(bundled_node.is_file())
        self.assertEqual(bundled_node.stat().st_mode & 0o777, 0o755)
        self.assertTrue(entry_js.is_file())
        self.assertEqual(entry_js.stat().st_mode & 0o777, 0o644)
        self.assertTrue(argon2_dir.is_dir() and not argon2_dir.is_symlink())
        self.assertTrue(bin_sym.is_symlink())
        self.assertEqual(os.readlink(bin_sym), '../argon2/argon2.js')
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.151.0')
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').stat().st_mode & 0o777, 0o644)

        symlink = self.fx.root / 'usr/local/bin/code-server'
        self.assertTrue(symlink.is_symlink())
        self.assertEqual(os.readlink(symlink), str(launcher))

        cmds = [json.loads(l) for l in (self.fx.root / 'commands.jsonl').read_text().splitlines()]

        # apt-get installs git and openssh-client for Source Control on minimal hosts
        apt_install = [c['args'] for c in cmds if c['cmd'] == 'apt-get' and 'install' in c['args']]
        self.assertEqual(len(apt_install), 1)
        self.assertIn('git', apt_install[0])
        self.assertIn('openssh-client', apt_install[0])

        # Download curl receives AF_DOWNLOAD_MAX_TIME=1800
        dl_curls = [
            c['args'] for c in cmds
            if c['cmd'] == 'curl' and any('code-server-4.151.0-linux-amd64.tar.gz' in a for a in c['args'])
        ]
        self.assertTrue(dl_curls)
        self.assertIn('--max-time', dl_curls[0])
        self.assertEqual(dl_curls[0][dl_curls[0].index('--max-time') + 1], '1800')

        # System user created with hyphenated name, nologin shell, and no sudo
        useradd_cmds = [c['args'] for c in cmds if c['cmd'] == 'useradd']
        self.assertEqual(len(useradd_cmds), 1)
        self.assertEqual(useradd_cmds[0][-1], 'code-server')
        self.assertIn('--system', useradd_cmds[0])
        self.assertIn('--shell', useradd_cmds[0])
        self.assertEqual(useradd_cmds[0][useradd_cmds[0].index('--shell') + 1], f'{self.fx.root}/usr/sbin/nologin')
        self.assertIn(f'{self.fx.root}/var/lib/code-server', useradd_cmds[0])
        self.assertFalse(any(c['cmd'] in ('usermod', 'visudo') for c in cmds))

        # Runtime directories all 0750, and NEVER recursive chown into user-writable /var/lib/code-server
        for rel in (
            'var/lib/code-server',
            'var/lib/code-server/data',
            'var/lib/code-server/extensions',
            'var/lib/code-server/workspace',
            'var/lib/code-server/.config',
            'var/lib/code-server/.local',
            'var/lib/code-server/.local/share',
            'var/lib/code-server/.cache',
        ):
            d = self.fx.root / rel
            self.assertTrue(d.is_dir(), rel)
            self.assertEqual(d.stat().st_mode & 0o777, 0o750)

        chown_cmds = [c['args'] for c in cmds if c['cmd'] == 'chown']
        for ch_args in chown_cmds:
            if any('/var/lib/code-server' in a for a in ch_args):
                self.assertIn('-h', ch_args)
                self.assertFalse(any('R' in a for a in ch_args if a.startswith('-')), f'Recursive chown into state dir: {ch_args}')
        self.assertTrue(
            any(
                '-h' in a and 'root:code-server' in a and f'{self.fx.root}/etc/code-server/config.yaml' in a
                for a in chown_cmds
            ),
            f'Expected chown -h root:code-server on config.yaml, got {chown_cmds}',
        )

        # Config file: root:code-server 0640, loopback bind, auth: password, argon2 hashed-password, cert: false
        cfg = self.fx.root / 'etc/code-server/config.yaml'
        self.assertTrue(cfg.is_file())
        self.assertEqual(cfg.stat().st_mode & 0o777, 0o640)
        cfg_text = cfg.read_text()
        self.assertIn('bind-addr: "127.0.0.1:8415"', cfg_text)
        self.assertIn('auth: password', cfg_text)
        self.assertIn('cert: false', cfg_text)
        self.assertRegex(cfg_text, r'(?m)^hashed-password:\s*"\$argon2id\$v=19\$m=65536,p=4,t=3\$[^"]+"$')
        self.assertNotIn('0.0.0.0', cfg_text)
        self.assertNotIn('initial-master-secret-123', cfg_text)

        # Bundled node ran unprivileged via env -i ... runuser -u code-server -- env -i ... <node>
        # from cwd / (traversable, root-owned, no IDE-writable package.json), with HOME=/nonexistent
        # re-applied after runuser's passwd HOME reset, env scrubbed BEFORE crossing the privilege
        # boundary, and ONLY after systemctl stop.
        runuser_cmds = [c['args'] for c in cmds if c['cmd'] == 'runuser']
        self.assertEqual(len(runuser_cmds), 1)
        self.assertEqual(runuser_cmds[0][:3], ['-u', 'code-server', '--'])
        # The fixture rewrites /usr/bin to live under the test root.
        self.assertEqual(runuser_cmds[0][3:7], [f'{self.fx.root}/usr/bin/env', '-i', f'PATH={self.fx.root}/usr/bin:/bin', 'HOME=/nonexistent'])
        self.assertEqual(runuser_cmds[0][7], str(bundled_node))

        stop_indices = [
            idx for idx, c in enumerate(cmds)
            if c['cmd'] == 'systemctl' and 'stop' in c['args'] and 'af-code-server' in c['args']
        ]
        runuser_indices = [idx for idx, c in enumerate(cmds) if c['cmd'] == 'runuser']
        self.assertTrue(stop_indices, f'Expected systemctl stop before hashing: {cmds}')
        self.assertEqual(len(runuser_indices), 1)
        self.assertLess(stop_indices[0], runuser_indices[0], 'Hashing step must run only after systemctl stop')

        expected_cwd = '/'
        runuser_calls = [json.loads(l) for l in (self.fx.root / 'runuser-invocations.jsonl').read_text().splitlines()]
        self.assertEqual(len(runuser_calls), 1)
        self.assertEqual(runuser_calls[0]['cwd'], expected_cwd)
        self.assertNotIn('MASTER_PASS', runuser_calls[0]['env_keys'])
        self.assertFalse(
            any(k.startswith('AF_') for k in runuser_calls[0]['env_keys']),
            f'AF_* leaked into runuser env: {runuser_calls[0]["env_keys"]}',
        )

        node_calls = [json.loads(l) for l in (self.fx.root / 'node-invocations.jsonl').read_text().splitlines()]
        self.assertEqual(len(node_calls), 1)
        self.assertEqual(node_calls[0]['cwd'], expected_cwd)
        self.assertEqual(node_calls[0]['home'], '/nonexistent')
        self.assertEqual(node_calls[0]['stdin_len'], len('initial-master-secret-123'))
        self.assertEqual(node_calls[0]['args'][0], '-e')
        self.assertIn('require(process.argv[1])', node_calls[0]['args'][1])
        self.assertIn('argon2.argon2id', node_calls[0]['args'][1])
        self.assertIn('fs.readFileSync(0, "utf8")', node_calls[0]['args'][1])
        self.assertEqual(node_calls[0]['args'][2], str(argon2_dir))
        self.assertNotIn('MASTER_PASS', node_calls[0]['env_keys'])
        self.assertNotIn('AF_CONFIG_PASS', node_calls[0]['env_keys'])
        self.assertFalse(
            any(k.startswith('AF_') for k in node_calls[0]['env_keys']),
            f'AF_* leaked into node env: {node_calls[0]["env_keys"]}',
        )
        self.assertNotIn('initial-master-secret-123', ' '.join(node_calls[0]['args']))
        self.assertNotIn('initial-master-secret-123', res.stdout + res.stderr)
        self.assertNotIn('initial-master-secret-123', (self.fx.root / 'commands.jsonl').read_text())

        # Hardened systemd unit with Environment=SHELL=/bin/bash so integrated terminal works with nologin passwd
        unit = self.fx.root / 'etc/systemd/system/af-code-server.service'
        unit_text = unit.read_text()
        self.assertIn('User=code-server', unit_text)
        self.assertIn('Group=code-server', unit_text)
        self.assertIn(f'Environment=HOME={self.fx.root}/var/lib/code-server', unit_text)
        self.assertIn('Environment=SHELL=/bin/bash', unit_text)
        self.assertIn('NoNewPrivileges=yes', unit_text)
        self.assertIn('ProtectSystem=strict', unit_text)
        self.assertIn('ProtectHome=true', unit_text)
        self.assertIn('PrivateTmp=yes', unit_text)
        self.assertIn(f'ReadWritePaths={self.fx.root}/var/lib/code-server', unit_text)
        self.assertIn(f'ReadOnlyPaths={self.fx.root}/etc/code-server {self.fx.root}/opt/code-server', unit_text)
        exec_lines = [l for l in unit_text.splitlines() if l.startswith('ExecStart=')]
        self.assertEqual(len(exec_lines), 1)
        self.assertIn('--disable-telemetry', exec_lines[0])
        self.assertIn('--disable-update-check', exec_lines[0])
        self.assertNotIn('--disable-workspace-trust', exec_lines[0])
        self.assertIn(f'--config {self.fx.root}/etc/code-server/config.yaml', exec_lines[0])
        self.assertIn(f'--user-data-dir {self.fx.root}/var/lib/code-server/data', exec_lines[0])
        self.assertIn(f'--extensions-dir {self.fx.root}/var/lib/code-server/extensions', exec_lines[0])
        self.assertTrue(exec_lines[0].endswith(f' {self.fx.root}/var/lib/code-server/workspace'))

        # Readiness checked at /healthz BEFORE lock written
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8415/healthz' and not p['lock_existed'] for p in probes))
        self.assertTrue((self.fx.root / 'install/.code-server.lock').exists())

    def test_argon2_hashing_failure_fails_closed_without_plaintext_password(self):
        # 1. Bundled node argon2 exits non-zero -> MUST fail closed (no plaintext password, full fresh rollback)
        special_pw = 'p@ss:with "quotes" #and $dollar\\'
        res = self.fx.run('install', TEST_NODE_HASH_MODE='fail', MASTER_PASS=special_pw)
        self.assertNotEqual(res.returncode, 0, 'Expected fail-closed when bundled argon2 hashing fails')
        self.assertFalse((self.fx.root / 'etc/code-server/config.yaml').exists())
        self.assertFalse((self.fx.root / 'install/.code-server.lock').exists())
        self.assertFalse((self.fx.root / 'opt/code-server').exists())
        self.assertFalse((self.fx.root / 'var/lib/code-server').exists())
        self.assertFalse((self.fx.root / 'etc/code-server').exists())
        self.assertFalse((self.fx.root / 'users/code-server').exists())
        self.assertFalse(list((self.fx.root / 'opt').glob('code-server.af-backup.*')))
        self.assertNotIn(special_pw, res.stdout + res.stderr)
        self.assertNotIn(special_pw, (self.fx.root / 'commands.jsonl').read_text())

        # 2. Archive missing bundled lib/node -> MUST also fail closed
        self.fx.build_release('4.151.0', arch='amd64', wrapped=True, include_node=False)
        res_missing = self.fx.run('install', MASTER_PASS=special_pw)
        self.assertNotEqual(res_missing.returncode, 0, 'Expected fail-closed when bundled lib/node is missing')
        self.assertFalse((self.fx.root / 'etc/code-server/config.yaml').exists())
        self.assertFalse((self.fx.root / 'install/.code-server.lock').exists())

    def test_symlink_toctou_between_validation_and_activation_is_refused(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.150.0').returncode, 0)

        for plant_mode in ('local', 'workspace'):
            # Reset TOCTOU marker and create a fresh root-owned target directory outside /var/lib/code-server
            (self.fx.root / '.toctou-planted').unlink(missing_ok=True)
            target_dir = self.fx.root / f'etc/root-owned-target-{plant_mode}'
            target_dir.mkdir(parents=True, exist_ok=True)
            (target_dir / 'sentinel.txt').write_text('root-secret\n')
            target_dir.chmod(0o700)

            res = self.fx.run(
                'update',
                TEST_VERSION='4.151.0',
                TEST_PLANT_SYMLINK_AFTER_VALIDATE=plant_mode,
                TEST_SYMLINK_TARGET=str(target_dir),
            )
            self.assertNotEqual(res.returncode, 0, f'Expected symlink TOCTOU refusal for {plant_mode}')
            # Assert the failure was specifically due to the planted symlink rejection (ELOOP/ENOTDIR)
            planted_name = '.local' if plant_mode == 'local' else 'workspace'
            combined_out = res.stdout + res.stderr
            self.assertIn(planted_name, combined_out, f'Expected failure output to name {planted_name}: {combined_out}')
            self.assertRegex(
                combined_out,
                r'Too many levels of symbolic links|Not a directory|ELOOP|ENOTDIR',
                f'Expected symlink rejection reason in output: {combined_out}',
            )

            # Target directory MUST be completely untouched: mode still 0700, no 'share' created, no chown on target
            self.assertEqual(target_dir.stat().st_mode & 0o777, 0o700)
            self.assertFalse((target_dir / 'share').exists())
            self.assertEqual((target_dir / 'sentinel.txt').read_text(), 'root-secret\n')
            cmds = [json.loads(l) for l in (self.fx.root / 'commands.jsonl').read_text().splitlines()]
            self.assertFalse(
                any(c['cmd'] == 'chown' and any(str(target_dir) in a for a in c['args']) for c in cmds),
                f'chown touched symlink target {target_dir}',
            )
            # Rollback restored v4.150.0 and kept service active
            self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.150.0')
            self.assertTrue((self.fx.root / 'systemd-state/af-code-server.active').exists())

            # Restore directory before second iteration
            planted = self.fx.root / 'var/lib/code-server' / ('.local' if plant_mode == 'local' else 'workspace')
            if planted.is_symlink():
                planted.unlink()
            planted.mkdir(mode=0o750, exist_ok=True)

    def test_large_release_json_over_140kb_succeeds_without_e2big(self):
        # Also pre-export RELEASE_JSON in the caller environment to verify `declare +x RELEASE_JSON=""`
        # strips any inherited export attribute before storing >140 KB release metadata.
        res = self.fx.run('install', TEST_LARGE_RELEASE_JSON='1', RELEASE_JSON='caller-pre-exported-json')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.151.0')
        self.assertTrue((self.fx.root / 'install/.code-server.lock').exists())

    def test_disk_space_preflight_fails_before_download(self):
        for target, avail_kb in (('scratch', '500000'), ('opt', '1000000')):
            (self.fx.root / 'commands.jsonl').unlink(missing_ok=True)
            res = self.fx.run('install', TEST_DF_TARGET=target, TEST_DF_AVAIL_KB=avail_kb)
            self.assertNotEqual(res.returncode, 0, f'Expected disk preflight failure for {target}')
            cmds = [json.loads(l) for l in (self.fx.root / 'commands.jsonl').read_text().splitlines()]
            self.assertFalse(
                any(c['cmd'] == 'curl' and any('code-server-4.151.0-linux-amd64.tar.gz' in a for a in c['args']) for c in cmds),
                f'Download ran despite insufficient disk space on {target}',
            )
            self.assertFalse((self.fx.root / 'opt/code-server').exists())
            self.assertFalse((self.fx.root / 'users/code-server').exists())

        # On update, /var/lib/code-server/data size (du -skP, no symlink following) is added to /opt requirement.
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.150.0').returncode, 0)
        (self.fx.root / 'commands.jsonl').unlink(missing_ok=True)
        # 600000 KiB (~586 MiB) data dir + 1536 MiB base = 2122 MiB required; 1800000 KiB (~1757 MiB) must fail preflight.
        r_data_fail = self.fx.run(
            'update',
            TEST_VERSION='4.151.0',
            TEST_DF_TARGET='opt',
            TEST_DF_AVAIL_KB='1800000',
            TEST_DU_DATA_KB='600000',
        )
        self.assertNotEqual(r_data_fail.returncode, 0, 'Expected /opt preflight to include /var/lib/code-server/data size')
        cmds = [json.loads(l) for l in (self.fx.root / 'commands.jsonl').read_text().splitlines()]
        du_cmds = [c['args'] for c in cmds if c['cmd'] == 'du']
        self.assertTrue(
            any('-skP' in a and any(x.endswith('/var/lib/code-server/data') for x in a) for a in du_cmds),
            f'Expected du -skP on /var/lib/code-server/data, got {du_cmds}',
        )
        self.assertFalse(
            any(c['cmd'] == 'curl' and any('code-server-4.151.0-linux-amd64.tar.gz' in a for a in c['args']) for c in cmds),
            'Download ran despite insufficient /opt space for data/ backup',
        )
        # With sufficient /opt space (2500000 KiB ~= 2441 MiB >= 2122 MiB), update succeeds.
        r_data_ok = self.fx.run(
            'update',
            TEST_VERSION='4.151.0',
            TEST_DF_TARGET='opt',
            TEST_DF_AVAIL_KB='2500000',
            TEST_DU_DATA_KB='600000',
        )
        self.assertEqual(r_data_ok.returncode, 0, r_data_ok.stdout + r_data_ok.stderr)

    def test_missing_master_pass_fails_before_download_or_stop(self):
        res = self.fx.run('install', MASTER_PASS='', AF_CONFIG_PASS='')
        self.assertNotEqual(res.returncode, 0)
        cmd_log = self.fx.root / 'commands.jsonl'
        cmds = [json.loads(l) for l in cmd_log.read_text().splitlines()] if cmd_log.exists() else []
        self.assertFalse(
            any(c['cmd'] in ('apt-get', 'curl', 'useradd', 'systemctl') for c in cmds),
            f'Unexpected host mutations before credential check: {cmds}',
        )

    def test_config_yaml_reconciliation_anchors_column0_and_strips_deprecated_host_port(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.150.0', AF_APP_PORT='8407').returncode, 0)
        cfg = self.fx.root / 'etc/code-server/config.yaml'
        cfg.write_text(
            cfg.read_text()
            + 'host: 0.0.0.0\n'
            + 'port: 9999\n'
            + '"host": 0.0.0.0\n'
            + "'host': 0.0.0.0\n"
            + '"port": 9998\n'
            + "'port': 9997\n"
            + 'welcome-text: |-\n'
            + '  bind-addr: 0.0.0.0:1111\n'
            + '  host: 0.0.0.0\n'
            + '  "host": 0.0.0.0\n'
            + "  'host': 0.0.0.0\n"
            + '  port: 2222\n'
            + '  "port": 2223\n'
            + "  'port': 2224\n"
            + '  password: "block-scalar-not-a-secret"\n'
        )

        res = self.fx.run(
            'reinstall',
            TEST_VERSION='4.151.0',
            AF_APP_PORT='8425',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotated-column0-secret',
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        text = cfg.read_text()
        self.assertEqual(cfg.stat().st_mode & 0o777, 0o640)
        # Top-level deprecated host:/port: (both unquoted and quoted) stripped; top-level bind-addr reconciled
        self.assertNotRegex(text, r"""(?m)^(?:host|"host"|'host')\s*:""")
        self.assertNotRegex(text, r"""(?m)^(?:port|"port"|'port')\s*:""")
        self.assertRegex(text, r'(?m)^bind-addr:\s*"127\.0\.0\.1:8425"$')
        # Indented lines inside block scalar MUST remain completely intact
        self.assertIn('  bind-addr: 0.0.0.0:1111\n', text)
        self.assertIn('  host: 0.0.0.0\n', text)
        self.assertIn('  "host": 0.0.0.0\n', text)
        self.assertIn("  'host': 0.0.0.0\n", text)
        self.assertIn('  port: 2222\n', text)
        self.assertIn('  "port": 2223\n', text)
        self.assertIn("  'port': 2224\n", text)
        self.assertIn('  password: "block-scalar-not-a-secret"\n', text)

    def test_config_yaml_reconciliation_handles_quoted_bind_and_credential_keys(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.151.0').returncode, 0)
        cfg = self.fx.root / 'etc/code-server/config.yaml'
        text = re.sub(r'(?m)^bind-addr:.*$', '"bind-addr": 0.0.0.0:1111', cfg.read_text())
        text = re.sub(r'(?m)^hashed-password:.*$', "'hashed-password': \"operator-stale\"", text)
        cfg.write_text(text + '"password": "plain-operator"\n')

        res = self.fx.run(
            'reinstall',
            TEST_VERSION='4.151.0',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotated-quoted-secret',
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        text = cfg.read_text()
        # One canonical key each, so js-yaml never sees a duplicated mapping key.
        self.assertEqual(len(re.findall(r"""(?m)^["']?bind-addr["']?\s*:""", text)), 1, text)
        self.assertRegex(text, r'(?m)^bind-addr:\s*"127\.0\.0\.1:8407"$')
        self.assertNotIn('0.0.0.0:1111', text)
        self.assertNotIn('operator-stale', text)
        self.assertNotIn('plain-operator', text)
        self.assertEqual(len(re.findall(r"""(?m)^["']?(?:hashed-)?password["']?\s*:""", text)), 1, text)

    def test_rotation_after_unterminated_auth_line_keeps_yaml_lines_separate(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.151.0').returncode, 0)
        cfg = self.fx.root / 'etc/code-server/config.yaml'
        kept = [
            line for line in cfg.read_text().splitlines()
            if not re.match(r"""^["']?(?:hashed-password|password|auth)["']?\s*:""", line)
        ]
        # Credential key removed and a quoted "auth" key as the last line with no trailing newline.
        cfg.write_text('\n'.join(kept) + '\n"auth": password')

        res = self.fx.run(
            'reinstall',
            TEST_VERSION='4.151.0',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotated-after-auth',
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        text = cfg.read_text()
        self.assertRegex(text, r'(?m)^"auth": password\n')
        self.assertRegex(text, r'(?m)^hashed-password: ')
        self.assertNotIn('passwordhashed-password', text)
        self.assertEqual(len(re.findall(r'(?m)^(?:hashed-password|password)\s*:', text)), 1, text)
        try:
            import yaml  # type: ignore
        except ImportError:
            yaml = None
        if yaml is not None:
            self.assertIsInstance(yaml.safe_load(text), dict)

    def test_multiline_managed_values_are_refused_and_bom_is_handled(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.151.0').returncode, 0)
        cfg = self.fx.root / 'etc/code-server/config.yaml'
        base = [
            line for line in cfg.read_text().splitlines()
            if not re.match(r"""^["']?(?:hashed-password|password|auth)["']?\s*:""", line)
        ]
        for label, extra in (
            ('block-scalar-password', ['password: |', '  old-secret']),
            ('auth-next-line', ['auth:', '  password']),
            ('doc-end', ['auth: password', '...']),
        ):
            with self.subTest(case=label):
                original = '\n'.join(base + extra) + '\n'
                cfg.write_text(original)
                res = self.fx.run(
                    'reinstall',
                    TEST_VERSION='4.151.0',
                    AF_KEEP_EXISTING_SECRETS='0',
                    AF_CONFIG_PASS='rotated-multiline',
                )
                self.assertNotEqual(res.returncode, 0, label)
                self.assertEqual(cfg.read_text(), original, label)

        # A leading UTF-8 BOM must not hide bind-addr (no duplicate key) and is dropped on rewrite.
        cfg.write_text('\ufeff' + '\n'.join(base) + '\nauth: password\n', encoding='utf-8')
        res = self.fx.run('reinstall', TEST_VERSION='4.151.0', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='rotated-bom')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        text = cfg.read_text(encoding='utf-8')
        self.assertFalse(text.startswith('\ufeff'))
        self.assertEqual(len(re.findall(r'(?m)^bind-addr\s*:', text)), 1, text)

    def test_unsafe_tar_symlinks_fail_closed_before_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.150.0').returncode, 0)
        old_entry = (self.fx.root / 'opt/code-server/out/node/entry.js').read_text()

        # Escaping relative symlink
        self.fx.build_release('4.151.0', extra_symlinks=[('node_modules/escape', '../../../../etc/passwd')])
        r_esc = self.fx.run('update', TEST_VERSION='4.151.0')
        self.assertNotEqual(r_esc.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.150.0')
        self.assertEqual((self.fx.root / 'opt/code-server/out/node/entry.js').read_text(), old_entry)
        self.assertTrue((self.fx.root / 'systemd-state/af-code-server.active').exists())

        # Absolute symlink
        self.fx.build_release('4.151.0', extra_symlinks=[('node_modules/abs', '/etc/shadow')])
        r_abs = self.fx.run('update', TEST_VERSION='4.151.0')
        self.assertNotEqual(r_abs.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.150.0')

    def test_update_preserves_operator_config_data_extensions_workspace_and_secrets(self):
        res1 = self.fx.run('install', TEST_VERSION='4.150.0', AF_APP_PORT='8407')
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        cfg = self.fx.root / 'etc/code-server/config.yaml'
        orig_hash_line = next(l for l in cfg.read_text().splitlines() if l.startswith('hashed-password:'))

        # Simulate operator edits, user-data, extensions, and workspace files
        cfg.write_text(cfg.read_text() + 'app-name: "My Dev Box"\n# operator note\n')
        settings = self.fx.root / 'var/lib/code-server/data/User/settings.json'
        settings.parent.mkdir(parents=True, exist_ok=True)
        settings.write_text('{"editor.fontSize": 14}\n')
        ext = self.fx.root / 'var/lib/code-server/extensions/ms-python.python/package.json'
        ext.parent.mkdir(parents=True, exist_ok=True)
        ext.write_text('{"name":"python"}\n')
        proj = self.fx.root / 'var/lib/code-server/workspace/demo/main.py'
        proj.parent.mkdir(parents=True, exist_ok=True)
        proj.write_text('print("hello")\n')

        res2 = self.fx.run(
            'update',
            TEST_VERSION='4.151.0',
            AF_APP_PORT='8422',
            MASTER_PASS='different-master-pass',
            AF_CONFIG_PASS='ignored-because-keep-secrets',
            AF_KEEP_EXISTING_SECRETS='1',
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.151.0')

        cfg_text = cfg.read_text()
        self.assertEqual(cfg.stat().st_mode & 0o777, 0o640)
        self.assertIn('bind-addr: "127.0.0.1:8422"', cfg_text)
        self.assertNotIn('127.0.0.1:8407', cfg_text)
        self.assertIn('app-name: "My Dev Box"', cfg_text)
        self.assertIn('# operator note', cfg_text)
        self.assertIn(orig_hash_line, cfg_text)
        self.assertEqual(settings.read_text(), '{"editor.fontSize": 14}\n')
        self.assertEqual(ext.read_text(), '{"name":"python"}\n')
        self.assertEqual(proj.read_text(), 'print("hello")\n')

    def test_reinstall_secret_rotation_policy(self):
        def expected_hash_line(pw):
            salt_b64 = base64.b64encode(b'aetherflow-salt!').decode('ascii').rstrip('=')
            digest_b64 = base64.b64encode(hashlib.sha256(pw.encode('utf-8')).digest()).decode('ascii').rstrip('=')
            return f'hashed-password: "$argon2id$v=19$m=65536,p=4,t=3${salt_b64}${digest_b64}"'

        self.assertEqual(self.fx.run('install').returncode, 0)
        cfg = self.fx.root / 'etc/code-server/config.yaml'
        orig_hash = next(l for l in cfg.read_text().splitlines() if l.startswith('hashed-password:'))
        self.assertEqual(orig_hash, expected_hash_line('initial-master-secret-123'))

        # AF_KEEP_EXISTING_SECRETS=true with AF_CONFIG_PASS or AF_FORCE_PASSWORD_ROTATION=1 -> must NOT rotate
        r1 = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='true',
            AF_CONFIG_PASS='should-not-apply',
            AF_FORCE_PASSWORD_ROTATION='1',
        )
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertIn(orig_hash, cfg.read_text())

        # AF_KEEP_EXISTING_SECRETS=0 with EMPTY AF_CONFIG_PASS -> must NOT rotate
        r2 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='', MASTER_PASS='other-master')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn(orig_hash, cfg.read_text())

        # AF_KEEP_EXISTING_SECRETS=0 with nonempty AF_CONFIG_PASS -> MUST rotate (and hash only after systemctl stop)
        (self.fx.root / 'commands.jsonl').unlink(missing_ok=True)
        r3 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='rotated-secret-456')
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        rotated_lines = [l for l in cfg.read_text().splitlines() if l.startswith(('hashed-password:', 'password:'))]
        self.assertEqual(len(rotated_lines), 1)
        self.assertEqual(rotated_lines[0], expected_hash_line('rotated-secret-456'))
        self.assertNotEqual(rotated_lines[0], orig_hash)
        self.assertNotIn('rotated-secret-456', r3.stdout + r3.stderr)
        cmds_r3 = [json.loads(l) for l in (self.fx.root / 'commands.jsonl').read_text().splitlines()]
        self.assertNotIn('rotated-secret-456', (self.fx.root / 'commands.jsonl').read_text())
        stop_idx = next(i for i, c in enumerate(cmds_r3) if c['cmd'] == 'systemctl' and 'stop' in c['args'])
        runuser_idx = next(i for i, c in enumerate(cmds_r3) if c['cmd'] == 'runuser')
        self.assertLess(stop_idx, runuser_idx, 'Rotation hashing must run only after systemctl stop')

        # AF_KEEP_EXISTING_SECRETS=0 + AF_FORCE_PASSWORD_ROTATION=1 -> MUST rotate from MASTER_PASS to exact new hash
        prev_hash = rotated_lines[0]
        r4 = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='',
            AF_FORCE_PASSWORD_ROTATION='1',
            MASTER_PASS='forced-master-rotation-789',
        )
        self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
        forced_lines = [l for l in cfg.read_text().splitlines() if l.startswith(('hashed-password:', 'password:'))]
        self.assertEqual(len(forced_lines), 1)
        self.assertEqual(forced_lines[0], expected_hash_line('forced-master-rotation-789'))
        self.assertNotEqual(forced_lines[0], prev_hash)
        self.assertNotIn('forced-master-rotation-789', r4.stdout + r4.stderr)

    def test_checksum_mismatch_and_missing_digest_fail_before_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.150.0').returncode, 0)
        old_entry = (self.fx.root / 'opt/code-server/out/node/entry.js').read_text()

        r_bad = self.fx.run('update', TEST_VERSION='4.151.0', TEST_DIGEST_MODE='bad_release_json')
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.150.0')
        self.assertEqual((self.fx.root / 'opt/code-server/out/node/entry.js').read_text(), old_entry)
        self.assertTrue((self.fx.root / 'systemd-state/af-code-server.active').exists())

        r_missing = self.fx.run('update', TEST_VERSION='4.151.0', TEST_DIGEST_MODE='missing_digest')
        self.assertNotEqual(r_missing.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.150.0')
        self.assertTrue((self.fx.root / 'systemd-state/af-code-server.active').exists())

    def test_downgrade_refused_unless_explicitly_allowed(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.151.0').returncode, 0)
        r_deny = self.fx.run('update', TEST_VERSION='4.150.0', AF_TARGET_VERSION='4.150.0')
        self.assertNotEqual(r_deny.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.151.0')

        r_allow = self.fx.run('update', TEST_VERSION='4.150.0', AF_TARGET_VERSION='4.150.0', AF_ALLOW_DOWNGRADE='1')
        self.assertEqual(r_allow.returncode, 0, r_allow.stdout + r_allow.stderr)
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.150.0')

    def test_failed_activation_rolls_back_tree_config_user_data_and_extensions_json(self):
        # Fresh install failure leaves no lock, no app tree, no backup dir, no config, no state dir, no etc dir, no user, no CLI symlink
        r_fresh_fail = self.fx.run('install', TEST_FAILURE='readiness')
        self.assertNotEqual(r_fresh_fail.returncode, 0)
        self.assertFalse((self.fx.root / 'install/.code-server.lock').exists())
        self.assertFalse((self.fx.root / 'opt/code-server').exists())
        self.assertFalse(list((self.fx.root / 'opt').glob('code-server.af-backup.*')))
        self.assertFalse((self.fx.root / 'etc/code-server').exists())
        self.assertFalse((self.fx.root / 'var/lib/code-server').exists())
        self.assertFalse((self.fx.root / 'users/code-server').exists())
        self.assertFalse((self.fx.root / 'usr/local/bin/code-server').exists())

        # Healthy v4.150.0 install
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.150.0', AF_APP_PORT='8407').returncode, 0)
        old_entry = (self.fx.root / 'opt/code-server/out/node/entry.js').read_text()
        old_cfg = (self.fx.root / 'etc/code-server/config.yaml').read_text()
        settings = self.fx.root / 'var/lib/code-server/data/User/settings.json'
        settings.parent.mkdir(parents=True, exist_ok=True)
        settings.write_text('{"theme": "before-update"}\n')
        ext_json = self.fx.root / 'var/lib/code-server/extensions/extensions.json'
        ext_json.write_text('[{"identifier":{"id":"ms-python.python"}}]\n')
        # Set sticky + exec bits (0o1750) to verify snapshot/restore masks modes with & 0o666 -> 0o0640
        ext_json.chmod(0o1750)
        ext_pkg = self.fx.root / 'var/lib/code-server/extensions/ms-python.python/package.json'
        ext_pkg.parent.mkdir(parents=True, exist_ok=True)
        ext_pkg.write_text('{"name":"python"}\n')

        # Attempt update to v4.151.0 with port change, password rotation, and simulated data+extensions.json mutation
        r_fail = self.fx.run(
            'update',
            TEST_VERSION='4.151.0',
            AF_APP_PORT='8499',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotated-during-failed-update',
            TEST_MUTATE_DATA_ON_START='1',
            TEST_FAILURE='readiness',
        )
        self.assertNotEqual(r_fail.returncode, 0)

        # Full rollback of tree, receipt, config.yaml, user-data, extensions.json (mode masked & 0o666), and active service
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.150.0')
        self.assertEqual((self.fx.root / 'opt/code-server/out/node/entry.js').read_text(), old_entry)
        self.assertEqual((self.fx.root / 'etc/code-server/config.yaml').read_text(), old_cfg)
        self.assertEqual(settings.read_text(), '{"theme": "before-update"}\n')
        self.assertEqual(ext_json.read_text(), '[{"identifier":{"id":"ms-python.python"}}]\n')
        self.assertEqual(stat.S_IMODE(ext_json.stat().st_mode), 0o640)
        self.assertTrue((self.fx.root / 'users/code-server').exists())
        self.assertTrue((self.fx.root / 'systemd-state/af-code-server.active').exists())

        # Verify snapshot captured extensions.json file only (NOT the extension tree)
        backups = sorted((self.fx.root / 'opt').glob('code-server.af-backup.*'), key=lambda p: p.stat().st_mtime_ns)
        self.assertTrue(backups)
        latest_backup = backups[-1]
        self.assertTrue((latest_backup / 'extensions.json').is_file())
        self.assertFalse((latest_backup / 'ms-python.python').exists())
        self.assertFalse((latest_backup / 'extensions').exists())

    def test_failed_update_unlinks_extensions_json_when_previously_absent(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.150.0').returncode, 0)
        ext_json = self.fx.root / 'var/lib/code-server/extensions/extensions.json'
        self.assertFalse(ext_json.exists())

        # Simulated failed update creates extensions.json during startup before readiness fails
        r_fail = self.fx.run(
            'update',
            TEST_VERSION='4.151.0',
            TEST_MUTATE_DATA_ON_START='1',
            TEST_FAILURE='readiness',
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertFalse(ext_json.exists(), 'Rollback must unlink extensions.json created when previously absent')
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.150.0')
        self.assertTrue((self.fx.root / 'systemd-state/af-code-server.active').exists())

    def test_midway_stage_app_archive_failure_cleans_up_tmp_extract(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.150.0').returncode, 0)
        # Fail systemctl stop inside stage_app_archive AFTER stage_app_archive replaced the EXIT trap
        r_fail = self.fx.run('update', TEST_VERSION='4.151.0', TEST_FAILURE='stop')
        self.assertNotEqual(r_fail.returncode, 0)
        scratch = self.fx.root / 'tmp/scratch'
        leftovers = list(scratch.glob('code-server-*')) if scratch.is_dir() else []
        self.assertEqual(leftovers, [], f'Mid-way stage_app_archive failure leaked scratch files: {leftovers}')

    def test_parent_dirs_created_0755_under_umask_077(self):
        # Force /opt to 0700 and remove /var/lib so both af_mkdir_p_0755 and ensure_dir_fd_based must create/fix them
        (self.fx.root / 'opt').chmod(0o700)
        shutil.rmtree(self.fx.root / 'var/lib')
        res = self.fx.run('install', TEST_VERSION='4.151.0')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(stat.S_IMODE((self.fx.root / 'opt').stat().st_mode), 0o755)
        self.assertEqual(stat.S_IMODE((self.fx.root / 'var/lib').stat().st_mode), 0o755)

    def test_orphaned_state_dir_without_user_is_refused_before_mutation(self):
        orphan_file = self.fx.root / 'var/lib/code-server/workspace/keep.txt'
        orphan_file.parent.mkdir(parents=True, exist_ok=True)
        orphan_file.write_text('operator-orphan-data\n')
        self.assertFalse((self.fx.root / 'users/code-server').exists())

        res = self.fx.run('install', TEST_VERSION='4.151.0')
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr
        self.assertIn('code-server', combined)
        self.assertIn('already exists', combined)
        self.assertFalse((self.fx.root / 'users/code-server').exists())
        self.assertEqual(orphan_file.read_text(), 'operator-orphan-data\n')
        cmd_log = self.fx.root / 'commands.jsonl'
        cmds = [json.loads(l) for l in cmd_log.read_text().splitlines()] if cmd_log.exists() else []
        self.assertFalse(
            any(c['cmd'] in ('apt-get', 'curl', 'useradd', 'chown', 'systemctl') for c in cmds),
            f'Unexpected host mutations on orphaned state dir refusal: {cmds}',
        )

    def test_retained_uninstall_reinstall_and_delete_data_purge(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='4.150.0').returncode, 0)
        self.assertEqual(self.fx.run('update', TEST_VERSION='4.151.0').returncode, 0)
        orig_cfg = (self.fx.root / 'etc/code-server/config.yaml').read_text()
        (self.fx.root / 'var/lib/code-server/operator-data.sentinel').write_text('keep-me\n')
        (self.fx.root / 'var/lib/code-server/workspace/repo.txt').write_text('my-code\n')

        # Retained uninstall (default DELETE_DATA=false)
        r_ret = self.fx.run('remove', DELETE_DATA='false')
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
        self.assertFalse((self.fx.root / 'etc/systemd/system/af-code-server.service').exists())
        self.assertFalse((self.fx.root / 'opt/code-server').exists())
        self.assertFalse((self.fx.root / 'usr/local/bin/code-server').exists())
        self.assertFalse((self.fx.root / 'install/.code-server.lock').exists())
        self.assertTrue((self.fx.root / 'install/.code-server.retained').exists())
        self.assertTrue((self.fx.root / 'var/lib/code-server/operator-data.sentinel').exists())
        self.assertTrue((self.fx.root / 'var/lib/code-server/workspace/repo.txt').exists())
        self.assertTrue((self.fx.root / 'etc/code-server/config.yaml').exists())
        self.assertTrue((self.fx.root / 'users/code-server').exists())

        # Reinstall after retained uninstall preserves data + secrets
        r_re = self.fx.run('install', TEST_VERSION='4.151.0', MASTER_PASS='brand-new-master-pass')
        self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)
        self.assertTrue((self.fx.root / 'var/lib/code-server/operator-data.sentinel').exists())
        self.assertEqual((self.fx.root / 'var/lib/code-server/workspace/repo.txt').read_text(), 'my-code\n')
        self.assertEqual((self.fx.root / 'etc/code-server/config.yaml').read_text(), orig_cfg)

        # Full purge (DELETE_DATA=true)
        r_purge = self.fx.run('remove', DELETE_DATA='true')
        self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
        self.assertFalse((self.fx.root / 'opt/code-server').exists())
        self.assertFalse(list((self.fx.root / 'opt').glob('code-server.af-backup.*')))
        self.assertFalse((self.fx.root / 'var/lib/code-server').exists())
        self.assertFalse((self.fx.root / 'etc/code-server').exists())
        self.assertFalse((self.fx.root / 'users/code-server').exists())
        self.assertFalse((self.fx.root / 'install/.code-server.lock').exists())
        self.assertFalse((self.fx.root / 'install/.code-server.retained').exists())

    def test_unmanaged_usr_local_bin_code_server_is_never_clobbered(self):
        unmanaged = self.fx.root / 'usr/local/bin/code-server'
        unmanaged.write_text('#!/bin/sh\necho custom\n')
        unmanaged.chmod(0o755)

        self.assertEqual(self.fx.run('install').returncode, 0)
        self.assertFalse(unmanaged.is_symlink())
        self.assertIn('echo custom', unmanaged.read_text())

        self.assertEqual(self.fx.run('remove', DELETE_DATA='true').returncode, 0)
        self.assertTrue(unmanaged.is_file())
        self.assertIn('echo custom', unmanaged.read_text())

    def test_port_validation_and_bind_address_override(self):
        for bad_port in ('80', '1023', '65536', 'notaport'):
            r = self.fx.run('install', AF_APP_PORT=bad_port)
            self.assertNotEqual(r.returncode, 0, f'Expected failure for port {bad_port}')

        r_v6 = self.fx.run('install', AF_APP_PORT='8407', AF_BIND_ADDRESS='::1')
        self.assertEqual(r_v6.returncode, 0, r_v6.stdout + r_v6.stderr)
        self.assertIn('bind-addr: "[::1]:8407"', (self.fx.root / 'etc/code-server/config.yaml').read_text())

        # Wildcard bind normalizes readiness probe to 127.0.0.1
        (self.fx.root / 'readiness-probes.jsonl').unlink(missing_ok=True)
        r_wild = self.fx.run('reinstall', AF_APP_PORT='8407', AF_BIND_ADDRESS='0.0.0.0')
        self.assertEqual(r_wild.returncode, 0, r_wild.stdout + r_wild.stderr)
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8407/healthz' for p in probes))

    def test_flat_archive_layout_and_arm64_architecture(self):
        self.fx.build_release('4.151.0', arch='arm64', wrapped=False, include_node=True)
        res = self.fx.run('install', TEST_ARCH='arm64')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.fx.root / 'opt/code-server/.af-version').read_text().strip(), '4.151.0')
        cmds = (self.fx.root / 'commands.jsonl').read_text()
        self.assertIn('code-server-4.151.0-linux-arm64.tar.gz', cmds)


class CodeServerCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "code-server")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == '__main__':
    unittest.main()
