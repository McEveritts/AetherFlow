#!/usr/bin/env python3
"""Lifecycle and security regression tests for the native ntfy marketplace package."""
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import unittest

try:
    import yaml
except ImportError:
    yaml = None

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source


MOCK_HOST_CMD = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

DEFAULT_ROOT = '__TEST_ROOT__'
REAL_PYTHON3 = '__REAL_PYTHON3__'
root = Path(os.environ.get('TEST_ROOT') or DEFAULT_ROOT)
env_file = root / '.af-test-env.json'
snap = json.loads(env_file.read_text()) if env_file.exists() else {}


def cfg(key, default=''):
    return os.environ.get(key, snap.get(key, default))


command = Path(sys.argv[0]).name
args = sys.argv[1:]
failure = cfg('TEST_FAILURE', '')
version = cfg('TEST_VERSION', '2.38.4')
arch = cfg('TEST_ARCH', 'amd64')
ntfy_arch = {'amd64': 'linux_amd64', 'arm64': 'linux_arm64', 'armhf': 'linux_armv7'}.get(arch, 'linux_amd64')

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
elif command == 'runuser':
    target_user = ''
    whitelist = []
    idx = 0
    while idx < len(args):
        if args[idx] == '--':
            idx += 1
            break
        elif args[idx] == '-u' and idx + 1 < len(args):
            target_user = args[idx + 1]
            idx += 2
        elif args[idx] in ('-w', '--whitelist-environment') and idx + 1 < len(args):
            whitelist.extend(v.strip() for v in args[idx + 1].split(',') if v.strip())
            idx += 2
        elif args[idx].startswith('--whitelist-environment='):
            whitelist.extend(v.strip() for v in args[idx].split('=', 1)[1].split(',') if v.strip())
            idx += 2
        else:
            idx += 1
    inner = args[idx:]
    if not inner:
        sys.exit(1)
    # Real util-linux `runuser -u` keeps the caller's environment; -w/--whitelist-environment only
    # applies together with --login (which cannot be combined with -u). Mirror that faithfully.
    child_env = dict(os.environ)
    child_env['TEST_ROOT'] = str(root)
    child_env['AF_MOCK_RUNUSER_USER'] = target_user
    res = subprocess.run(inner, env=child_env)
    sys.exit(res.returncode)
elif command == 'id':
    user = args[-1] if args else ''
    if (root / 'users' / user).exists():
        if '-g' in args:
            print(cfg('TEST_NTFY_GID', str(os.getgid())))
        else:
            print(cfg('TEST_NTFY_UID', str(os.getuid())))
        sys.exit(0)
    sys.exit(1)
elif command == 'getent':
    if len(args) >= 2 and args[0] in ('passwd', 'group'):
        if (root / 'users' / args[1]).exists():
            print(f'{args[1]}:x:999:999::/var/lib/ntfy:/usr/sbin/nologin')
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
        active_file.unlink(missing_ok=True)
        swap_spec = root / 'swap-on-stop.json'
        if unit_key == 'af-ntfy' and swap_spec.is_file():
            swaps = json.loads(swap_spec.read_text())
            swap_spec.unlink(missing_ok=True)
            for path_str, target_str in swaps.items():
                p = Path(path_str)
                if p.is_symlink() or p.is_file():
                    p.unlink()
                elif p.is_dir():
                    shutil.rmtree(p)
                p.symlink_to(target_str)
    elif sub in ('start', 'restart'):
        if sub == 'restart' and failure == 'restart':
            sys.exit(1)
        active_file.touch()
        mutate_spec = root / 'mutate-on-start.json'
        if unit_key == 'af-ntfy' and mutate_spec.is_file():
            mutations = json.loads(mutate_spec.read_text())
            mutate_spec.unlink(missing_ok=True)
            for rel_or_abs, payload in mutations.items():
                p = Path(rel_or_abs)
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_bytes(payload.encode('utf-8'))
    elif sub == 'reset-failed':
        pass
elif command == 'mountpoint':
    target = next((a for a in reversed(args) if not a.startswith('-')), '')
    spec_file = root / '.af-mock-fs.json'
    if target and spec_file.is_file():
        spec = json.loads(spec_file.read_text())
        mounts = {os.path.normpath(p) for p in spec.get('mountpoints', [])}
        if os.path.normpath(target) in mounts:
            if '-q' not in args:
                print(f'{target} is a mountpoint')
            sys.exit(0)
    sys.exit(1)
elif command == 'curl':
    # Consume any -K - stdin config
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
    if url.startswith('http://') and '/v1/health' in url:
        lock_existed = (root / 'install/.ntfy.lock').exists()
        with (root / 'readiness-probes.jsonl').open('a') as f:
            f.write(json.dumps({'url': url, 'lock_existed': lock_existed}) + '\n')
        if failure == 'readiness':
            sys.exit(22)
        if failure == 'readiness_ipv4_only' and '127.0.0.1' in url:
            sys.exit(7)
        if '0.0.0.0' in url or '[::]:' in url:
            # Wildcard addresses are invalid probe targets
            sys.exit(7)
        if not (root / 'systemd-state/af-ntfy.active').exists():
            sys.exit(7)
        if write_out == '%{http_code}':
            print('200')
        else:
            print(json.dumps({'healthy': True, 'role': 'active'}))
        sys.exit(0)

    # github_latest_tag redirect probe
    if url == 'https://github.com/binwiederhier/ntfy/releases/latest' and '%{url_effective}' in write_out:
        print(f'https://github.com/binwiederhier/ntfy/releases/tag/v{version}')
        sys.exit(0)

    # GitHub Releases API
    if url.startswith('https://api.github.com/repos/binwiederhier/ntfy/releases/'):
        tag = f'v{version}'
        if '/releases/tags/' in url:
            tag = url.rsplit('/releases/tags/', 1)[1].split('?', 1)[0]
        clean_ver = tag[1:] if tag.startswith(('v', 'V')) else tag
        asset_name = f'ntfy_{clean_ver}_{ntfy_arch}.tar.gz'
        archive_path = root / f'releases/{asset_name}'
        if not archive_path.is_file():
            archive_path = root / 'releases/release.tar.gz'
        digest_mode = cfg('TEST_DIGEST_MODE', 'release_json')
        digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
        asset = {
            'name': asset_name,
            'browser_download_url': f'https://github.com/binwiederhier/ntfy/releases/download/{tag}/{asset_name}',
        }
        if digest_mode == 'release_json':
            asset['digest'] = 'sha256:' + digest
        elif digest_mode == 'bad_release_json':
            asset['digest'] = 'sha256:' + ('0' * 64)
        assets = [asset]
        if digest_mode in ('checksums_txt', 'bad_checksums_txt'):
            assets.append({
                'name': 'checksums.txt',
                'browser_download_url': f'https://github.com/binwiederhier/ntfy/releases/download/{tag}/checksums.txt',
            })
        payload = {'tag_name': tag, 'assets': assets}
        pad_bytes = int(cfg('TEST_RELEASE_JSON_PADDING_BYTES', '0') or '0')
        if pad_bytes > 0:
            payload['body'] = 'x' * pad_bytes
        print(json.dumps(payload))
        sys.exit(0)

    # Download targets
    if target and target != '/dev/null':
        bare = url.split('?', 1)[0]
        fname = bare.rsplit('/', 1)[-1]
        digest_mode = cfg('TEST_DIGEST_MODE', 'release_json')
        if fname == 'checksums.txt':
            if digest_mode in ('missing_digest',):
                sys.exit(22)
            tag_ver = url.split('/releases/download/', 1)[1].split('/', 1)[0].lstrip('v')
            asset_name = f'ntfy_{tag_ver}_{ntfy_arch}.tar.gz'
            archive_path = root / f'releases/{asset_name}'
            if not archive_path.is_file():
                archive_path = root / 'releases/release.tar.gz'
            digest = ('f' * 64) if digest_mode == 'bad_checksums_txt' else hashlib.sha256(archive_path.read_bytes()).hexdigest()
            Path(target).parent.mkdir(parents=True, exist_ok=True)
            Path(target).write_text(f'{digest}  {asset_name}\n')
            sys.exit(0)
        if bare.endswith(('.sha256', '.sha256sum')) or fname in ('sha256sums.txt', 'SHA256SUMS', 'SHA256SUMS.txt'):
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


MOCK_NTFY_BIN = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import sys

VERSION = '__BIN_VERSION__'
ROOT = Path('__TEST_ROOT__')

args = sys.argv[1:]
if args in (['--version'], ['-v']):
    print(f'ntfy version {VERSION}')
    sys.exit(0)

if not args or args[0] != 'user':
    sys.exit(0)

# Parse: ntfy user [--config=PATH] <subcommand> [flags] <username>
rest = args[1:]
config_path = os.environ.get('NTFY_CONFIG_FILE', '')
filtered = []
i = 0
while i < len(rest):
    if rest[i].startswith('--config='):
        config_path = rest[i].split('=', 1)[1]
        i += 1
    elif rest[i] in ('--config', '-c') and i + 1 < len(rest):
        config_path = rest[i + 1]
        i += 2
    else:
        filtered.append(rest[i])
        i += 1

subcmd = filtered[0] if filtered else ''
subargs = filtered[1:]
ignore_exists = '--ignore-exists' in subargs
role = 'user'
username = ''
for a in subargs:
    if a.startswith('--role='):
        role = a.split('=', 1)[1]
    elif not a.startswith('-'):
        username = a

# Read auth-file from top-level (non-indented) lines of config_path
auth_file = ''
if config_path and Path(config_path).is_file():
    for line in Path(config_path).read_text().splitlines():
        if line.startswith((' ', '\t')):
            continue
        m = re.match(r'^auth[-_]file\s*:\s*["\']?([^"\'#]+)["\']?', line)
        if m:
            auth_file = m.group(1).strip()

auth_existed_before = bool(auth_file) and os.path.exists(auth_file)
auth_mode_before = oct(os.stat(auth_file).st_mode & 0o777) if auth_existed_before else None
sidecar_modes_before = {
    suf: oct(os.stat(auth_file + suf).st_mode & 0o777)
    for suf in ('-wal', '-shm', '-journal')
    if auth_file and os.path.exists(auth_file + suf)
}

password = os.environ.get('NTFY_PASSWORD', '')
password_sha256 = hashlib.sha256(password.encode('utf-8')).hexdigest() if password else ''

with (ROOT / 'ntfy-invocations.jsonl').open('a') as f:
    f.write(json.dumps({
        'args': args,
        'subcmd': subcmd,
        'has_ntfy_password': bool(password),
        'ntfy_password_sha256': password_sha256,
        'ntfy_config_file': os.environ.get('NTFY_CONFIG_FILE', ''),
        'version': VERSION,
        'auth_file': auth_file,
        'auth_file_existed_before': auth_existed_before,
        'auth_file_mode_before': auth_mode_before,
        'sidecar_modes_before': sidecar_modes_before,
        'runuser_user': os.environ.get('AF_MOCK_RUNUSER_USER', ''),
        'has_release_json': 'RELEASE_JSON' in os.environ,
        'leaked_secrets': sorted(k for k in ('MASTER_PASS', 'MASTER_HA1', 'AF_CONFIG_PASS', 'AF_PASS', 'AF_GITHUB_TOKEN', 'GITHUB_TOKEN', 'AES_MASTER_KEY', 'NTFY_PASSWORD_HASH') if k in os.environ),
    }) + '\n')

# Upstream v2.38.4 cmd/user.go:474-477 createUserManager behavior:
# Fail closed if auth-file is not configured or does not exist on disk yet!
if not auth_file:
    sys.stderr.write('option database-url or auth-file not set; auth is unconfigured for this server\n')
    sys.exit(1)
if not os.path.exists(auth_file):
    sys.stderr.write('auth-file does not exist; please start the server at least once to create it\n')
    sys.exit(1)

mock_mode_file = ROOT / '.mock-ntfy-mode'
mock_mode = mock_mode_file.read_text().strip() if mock_mode_file.is_file() else ''

conn = sqlite3.connect(auth_file)
conn.execute('CREATE TABLE IF NOT EXISTS user (username TEXT PRIMARY KEY, password TEXT NOT NULL, role TEXT NOT NULL)')

if subcmd == 'list':
    if mock_mode == 'list_stderr_note':
        sys.stderr.write('ntfy-list-diagnostic-stderr\n')
    rows = conn.execute('SELECT username, role FROM user ORDER BY username').fetchall()
    for uname, urole in rows:
        print(f'user {uname} (role: {urole}, tier: none)')
        if urole == 'admin':
            print('- read-write access to all topics (admin role)')
        else:
            print('- no topic-specific permissions')
    print('user * (role: anonymous, tier: none)')
    print('- no access to any (other) topics (server config)')
    conn.close()
    sys.exit(0)

if subcmd in ('add', 'change-pass'):
    if not password:
        conn.close()
        sys.stderr.write('NTFY_PASSWORD required in non-interactive test\n')
        sys.exit(1)
    if len(password.encode('utf-8')) > 72:
        conn.close()
        sys.stderr.write('bcrypt: password length exceeds 72 bytes\n')
        sys.exit(1)

if subcmd == 'add':
    if mock_mode == 'silent_skip_add':
        conn.close()
        print(f'user {username} added with role {role}')
        sys.exit(0)
    if mock_mode == 'demote_add_to_user':
        role = 'user'
    existing = conn.execute('SELECT role FROM user WHERE username=?', (username,)).fetchone()
    if existing:
        if ignore_exists:
            print(f'user {username} already exists (exited successfully)')
            conn.close()
            sys.exit(0)
        sys.stderr.write(f'user {username} already exists\n')
        conn.close()
        sys.exit(1)
    conn.execute('INSERT INTO user(username, password, role) VALUES (?, ?, ?)', (username, password, role))
    conn.commit()
    conn.close()
    print(f'user {username} added with role {role}')
    sys.exit(0)
elif subcmd == 'change-pass':
    existing = conn.execute('SELECT role FROM user WHERE username=?', (username,)).fetchone()
    if not existing:
        sys.stderr.write(f'user {username} does not exist\n')
        conn.close()
        sys.exit(1)
    conn.execute('UPDATE user SET password=? WHERE username=?', (password, username))
    conn.commit()
    conn.close()
    print(f'changed password for user {username}')
    sys.exit(0)
elif subcmd == 'change-role':
    # Upstream: ntfy user change-role USERNAME ROLE
    positional = [a for a in subargs if not a.startswith('-')]
    if len(positional) != 2 or positional[1] not in ('admin', 'user'):
        conn.close()
        sys.stderr.write('usage: ntfy user change-role USERNAME ROLE\n')
        sys.exit(1)
    target_user, new_role = positional
    existing = conn.execute('SELECT role FROM user WHERE username=?', (target_user,)).fetchone()
    if not existing:
        sys.stderr.write(f'user {target_user} does not exist\n')
        conn.close()
        sys.exit(1)
    conn.execute('UPDATE user SET role=? WHERE username=?', (new_role, target_user))
    conn.commit()
    conn.close()
    print(f'changed role for user {target_user} to {new_role}')
    sys.exit(0)
else:
    conn.close()
    sys.stderr.write(f'unsupported subcommand: {subcmd}\n')
    sys.exit(1)
'''


_COMMON_HELPERS_CACHE = None


def _load_common_helpers():
    global _COMMON_HELPERS_CACHE
    if _COMMON_HELPERS_CACHE is None:
        source = read_common_sh_source()
        names = re.findall(r'(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$', source)
        _COMMON_HELPERS_CACHE = common_functions(*(n for n in names if n != 'seed_jellyfin_master_user'))
    return _COMMON_HELPERS_CACHE


class NtfyFixture:
    """Isolated temp-root fixture using real AetherFlow common.sh helpers and mocked host binaries."""

    def __init__(self):
        self.temp = tempfile.TemporaryDirectory(prefix='af-ntfy-test-', dir='/var/tmp')
        self.root = Path(self.temp.name)
        for rel in (
            'mock-bin', 'opt/AetherFlow/packages', 'etc/systemd/system',
            'var/log/aetherflow', 'var/lib', 'var/backups', 'usr/local/bin',
            'install', 'tmp', 'releases', 'users', 'systemd-state',
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        rendered_host = (
            MOCK_HOST_CMD
            .replace('__TEST_ROOT__', str(self.root))
            .replace('__REAL_PYTHON3__', sys.executable)
            .replace('__TESTS_DIR__', str(ROOT / 'tests'))
        )
        for name in (
            'apt-get', 'chown', 'useradd', 'usermod', 'userdel', 'groupdel',
            'id', 'getent', 'dpkg', 'install', 'systemctl', 'curl', 'sleep', 'runuser', 'mountpoint',
        ):
            p = self.root / 'mock-bin' / name
            p.write_text(rendered_host)
            p.chmod(0o755)
        py_wrapper = self.root / 'mock-bin' / 'python3'
        py_wrapper.write_text(
            f'#!{sys.executable}\n'
            'import json, os, sys\n'
            f'real_py = {sys.executable!r}\n'
            f'spec_path = {str(self.root / ".af-mock-fs.json")!r}\n'
            'args = sys.argv[1:]\n'
            'if not os.path.exists(spec_path) or "-" not in args:\n'
            '    os.execv(real_py, [real_py, *args])\n'
            'spec = json.loads(open(spec_path, "r", encoding="utf-8").read())\n'
            'mountpoints = {os.path.normpath(p) for p in spec.get("mountpoints", [])}\n'
            'alt_dev_paths = {os.path.normpath(p) for p in spec.get("alt_dev_paths", [])}\n'
            'uid_overrides = {os.path.normpath(k): int(v) for k, v in spec.get("uid_overrides", {}).items()}\n'
            'orig_ismount = os.path.ismount\n'
            'def fake_ismount(path):\n'
            '    if os.path.normpath(os.fsdecode(path)) in mountpoints:\n'
            '        return True\n'
            '    return orig_ismount(path)\n'
            'os.path.ismount = fake_ismount\n'
            'if alt_dev_paths or uid_overrides:\n'
            '    orig_lstat = os.lstat\n'
            '    orig_fstat = os.fstat\n'
            '    class _StatProxy:\n'
            '        def __init__(self, st, dev=None, uid=None):\n'
            '            self._st = st\n'
            '            self.st_dev = st.st_dev if dev is None else dev\n'
            '            self.st_uid = st.st_uid if uid is None else uid\n'
            '        def __getattr__(self, name):\n'
            '            return getattr(self._st, name)\n'
            '    def fake_lstat(path, *a, **kw):\n'
            '        st = orig_lstat(path, *a, **kw)\n'
            '        if isinstance(path, (str, bytes, os.PathLike)):\n'
            '            norm_p = os.path.normpath(os.fsdecode(path))\n'
            '            dev = (st.st_dev + 1) if norm_p in alt_dev_paths else None\n'
            '            uid = uid_overrides.get(norm_p)\n'
            '            if dev is not None or uid is not None:\n'
            '                return _StatProxy(st, dev=dev, uid=uid)\n'
            '        return st\n'
            '    def fake_fstat(fd):\n'
            '        st = orig_fstat(fd)\n'
            '        if uid_overrides:\n'
            '            try:\n'
            '                norm_p = os.path.normpath(os.readlink(f"/proc/self/fd/{fd}"))\n'
            '            except OSError:\n'
            '                norm_p = ""\n'
            '            if norm_p in uid_overrides:\n'
            '                return _StatProxy(st, uid=uid_overrides[norm_p])\n'
            '        return st\n'
            '    os.lstat = fake_lstat\n'
            '    os.fstat = fake_fstat\n'
            'dash_idx = args.index("-")\n'
            'sys.argv = ["-", *args[dash_idx + 1:]]\n'
            'code = sys.stdin.read()\n'
            'exec(compile(code, "<stdin>", "exec"), {"__name__": "__main__", "__file__": "<stdin>"})\n'
        )
        py_wrapper.chmod(0o755)

        helpers = self.rewrite(_load_common_helpers())
        overrides = r'''
set -euo pipefail
LOCK_DIR="$TEST_ROOT/install"
: "${AF_TEST_DISABLE_DETACHED_HELPERS:=1}"
: "${AF_CERTBOT_SYNC_BIN:=$TEST_ROOT/usr/local/bin/af-certbot-sync}"
export AF_TEST_DISABLE_DETACHED_HELPERS AF_CERTBOT_SYNC_BIN
require_root() { :; }
load_master_credentials() { :; }
get_base_domain() { printf '%s\n' "${TEST_BASE_DOMAIN-}"; }
'''
        common_path = self.root / 'opt/AetherFlow/packages/common.sh'
        common_path.write_text(helpers + overrides)
        (self.root / 'packages').mkdir(parents=True, exist_ok=True)
        (self.root / 'packages/common.sh').write_text(helpers + overrides)

        self.build_release('2.38.4', arch='linux_amd64', wrapped=True)
        self.build_release('2.38.3', arch='linux_amd64', wrapped=True)

    def close(self):
        self.temp.cleanup()

    def rewrite(self, text):
        prefixes = ('/usr/local', '/usr/bin', '/usr/sbin', '/usr/share', '/usr/lib',
                    '/opt', '/var', '/etc', '/srv', '/mnt', '/install', '/tmp', '/run', '/home', '/root')
        pattern = re.compile(r'(?<![\w/.-])(' + '|'.join(re.escape(p) for p in prefixes) + r')(?=/|[^\w.-]|$)')
        return pattern.sub(lambda m: str(self.root) + m.group(0), text)

    def build_release(self, version, arch='linux_amd64', wrapped=True):
        asset_name = f'ntfy_{version}_{arch}.tar.gz'
        bin_src = (
            MOCK_NTFY_BIN
            .replace('__BIN_VERSION__', version)
            .replace('__TEST_ROOT__', str(self.root))
        ).encode('utf-8')
        prefix = f'ntfy_{version}_{arch}/' if wrapped else ''
        tar_path = self.root / 'releases' / asset_name
        with tarfile.open(tar_path, 'w:gz') as tf:
            for rel, payload, mode in (
                (prefix + 'ntfy', bin_src, 0o755),
                (prefix + 'LICENSE', b'Apache-2.0\n', 0o644),
                (prefix + 'server/server.yml', b'# upstream sample\n', 0o644),
            ):
                ti = tarfile.TarInfo(rel)
                ti.size = len(payload)
                ti.mode = mode
                tf.addfile(ti, io.BytesIO(payload))
        return tar_path

    def run(self, action='install', **env_overrides):
        if action in ('remove', 'uninstall'):
            src = (ROOT / 'packages/package/remove/removepackage-ntfy').read_text()
            script_path = self.root / 'packages/package/remove/removepackage-ntfy'
        else:
            src = (ROOT / 'packages/package/install/installpackage-ntfy').read_text()
            script_path = self.root / 'packages/package/install/installpackage-ntfy'
        script_path.parent.mkdir(parents=True, exist_ok=True)
        script_path.write_text(self.rewrite(src))
        script_path.chmod(0o755)

        env = {
            **os.environ,
            'PATH': f"{self.root / 'mock-bin'}:/usr/bin:/bin",
            'TEST_ROOT': str(self.root),
            'TEST_VERSION': '2.38.4',
            'TEST_BASE_DOMAIN': 'example.test',
            'TEST_DIGEST_MODE': 'release_json',
            'TEST_FAILURE': '',
            'MASTER_USER': 'admin',
            'MASTER_PASS': 'initial-master-secret-123',
            'AF_PACKAGE_ACTION': action,
            'AF_KEEP_EXISTING_SECRETS': '1' if action in ('update', 'reinstall') else '0',
            'AF_CONFIG_PASS': '',
            'AF_CONFIG_USER': '',
            'AF_APP_PORT': '8400',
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
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=int(os.environ.get('AF_TEST_SUBPROCESS_TIMEOUT', '60')),
        )

    def ntfy_users(self, db_path=None):
        db = db_path or (self.root / 'var/lib/ntfy/user.db')
        conn = sqlite3.connect(db)
        try:
            return {r[0]: (r[1], r[2]) for r in conn.execute('SELECT username, password, role FROM user').fetchall()}
        finally:
            conn.close()

    def logged_commands(self):
        path = self.root / 'commands.jsonl'
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


@unittest.skipUnless(os.name == 'posix' and shutil.which('bash'), 'Requires Linux Bash')
class NtfyInstallerTests(unittest.TestCase):
    def setUp(self):
        self.fx = NtfyFixture()
        self.addCleanup(self.fx.close)

    def test_fresh_install_full_config_hardening_and_lock_after_readiness(self):
        res = self.fx.run('install', AF_APP_PORT='8405', AF_GITHUB_TOKEN='ghp-fixture-token', NTFY_PASSWORD_HASH='$2a$10$attackersuppliedhash')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones 0..100
        self.assertIn('[PROGRESS:10]', res.stdout)
        self.assertIn('[PROGRESS:100]', res.stdout)

        # Binary, version receipt, safe CLI symlink
        binary = self.fx.root / 'opt/ntfy/ntfy'
        self.assertTrue(binary.is_file())
        self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.4')
        symlink = self.fx.root / 'usr/local/bin/ntfy'
        self.assertTrue(symlink.is_symlink())
        self.assertEqual(os.readlink(symlink), str(binary))

        # Config file contents & mode 0640
        cfg = self.fx.root / 'etc/ntfy/server.yml'
        self.assertTrue(cfg.is_file())
        self.assertEqual(cfg.stat().st_mode & 0o777, 0o640)
        cfg_text = cfg.read_text()
        self.assertIn('# af-managed-base-url: https://ntfy.example.test', cfg_text)
        self.assertIn('listen-http: "127.0.0.1:8405"', cfg_text)
        self.assertIn('base-url: "https://ntfy.example.test"', cfg_text)
        self.assertIn('behind-proxy: true', cfg_text)
        self.assertIn(f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"', cfg_text)
        self.assertIn(f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"', cfg_text)
        self.assertIn('auth-default-access: "deny-all"', cfg_text)
        self.assertIn(f'attachment-cache-dir: "{self.fx.root}/var/lib/ntfy/attachments"', cfg_text)
        self.assertIn('enable-signup: false', cfg_text)
        self.assertIn('enable-login: true', cfg_text)
        self.assertNotIn('0.0.0.0', cfg_text)

        # Admin seeded as ntfy user via NTFY_PASSWORD env, verified via list, NEVER in argv or logs; auth DB pre-created 0600
        self.assertEqual(self.fx.ntfy_users(), {'admin': ('initial-master-secret-123', 'admin')})
        self.assertEqual((self.fx.root / 'var/lib/ntfy/user.db').stat().st_mode & 0o777, 0o600)
        invocations = [json.loads(l) for l in (self.fx.root / 'ntfy-invocations.jsonl').read_text().splitlines()]
        self.assertEqual([inv['subcmd'] for inv in invocations], ['add', 'list'])
        self.assertTrue(invocations[0]['has_ntfy_password'])
        self.assertEqual(
            invocations[0]['ntfy_password_sha256'],
            hashlib.sha256(b'initial-master-secret-123').hexdigest(),
        )
        self.assertTrue(invocations[0]['auth_file_existed_before'])
        self.assertEqual(invocations[0]['auth_file_mode_before'], '0o600')
        self.assertEqual(invocations[0]['runuser_user'], 'ntfy')
        self.assertFalse(invocations[0]['has_release_json'])
        self.assertEqual(invocations[0]['leaked_secrets'], [])
        self.assertFalse(invocations[1]['has_ntfy_password'])
        self.assertEqual(invocations[1]['runuser_user'], 'ntfy')
        self.assertEqual(invocations[1]['leaked_secrets'], [])
        self.assertNotIn('initial-master-secret-123', ' '.join(invocations[0]['args']))
        self.assertNotIn('initial-master-secret-123', res.stdout + res.stderr)
        self.assertNotIn('initial-master-secret-123', (self.fx.root / 'commands.jsonl').read_text())
        self.assertNotIn('initial-master-secret-123', (self.fx.root / 'ntfy-invocations.jsonl').read_text())

        # Hardened systemd unit with UMask=0077
        unit = self.fx.root / 'etc/systemd/system/af-ntfy.service'
        unit_text = unit.read_text()
        self.assertIn('User=ntfy', unit_text)
        self.assertIn('Group=ntfy', unit_text)
        self.assertIn('UMask=0077', unit_text)
        self.assertIn('NoNewPrivileges=yes', unit_text)
        self.assertIn('ProtectSystem=strict', unit_text)
        self.assertIn('ProtectHome=true', unit_text)
        self.assertIn('PrivateTmp=yes', unit_text)
        self.assertIn(f'ReadWritePaths={self.fx.root}/var/lib/ntfy\n', unit_text)
        self.assertIn(f'ExecStart={self.fx.root}/opt/ntfy/ntfy serve --config {self.fx.root}/etc/ntfy/server.yml --no-log-dates', unit_text)

        # Readiness checked BEFORE lock written
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8405/v1/health' and not p['lock_existed'] for p in probes))
        self.assertTrue((self.fx.root / 'install/.ntfy.lock').exists())

    def test_mock_enforces_upstream_missing_auth_file_error_and_installer_precreates_db(self):
        # First install to get the mock binary on disk
        res = self.fx.run('install')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Verify installer pre-created user.db atomically (O_CREAT|O_EXCL|O_NOFOLLOW + fchmod/fchown),
        # NOT via `install /dev/null <auth_db>`, BEFORE runuser -u ntfy ... add
        cmds = self.fx.logged_commands()
        auth_db = str(self.fx.root / 'var/lib/ntfy/user.db')
        install_devnull = [
            c for c in cmds
            if c['cmd'] == 'install' and '/dev/null' in c['args'] and auth_db in c['args']
        ]
        self.assertEqual(install_devnull, [], f'Unexpected install /dev/null call: {install_devnull}')
        invocations = [json.loads(l) for l in (self.fx.root / 'ntfy-invocations.jsonl').read_text().splitlines()]
        self.assertGreaterEqual(len(invocations), 2)
        self.assertEqual(invocations[0]['subcmd'], 'add')
        self.assertTrue(invocations[0]['auth_file_existed_before'])
        self.assertEqual(invocations[0]['auth_file_mode_before'], '0o600')
        self.assertEqual(invocations[0]['runuser_user'], 'ntfy')

        # Directly invoking mock ntfy user add when auth-file does not exist MUST fail with upstream v2.38.4 error
        missing_cfg = self.fx.root / 'tmp/missing-auth.yml'
        missing_cfg.write_text(f'auth-file: "{self.fx.root}/var/lib/ntfy/does-not-exist.db"\n')
        direct = subprocess.run(
            [str(self.fx.root / 'opt/ntfy/ntfy'), 'user', f'--config={missing_cfg}', 'add', '--role=admin', 'alice'],
            env={**os.environ, 'NTFY_PASSWORD': 'secret'},
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(direct.returncode, 0)
        self.assertIn('auth-file does not exist; please start the server at least once to create it', direct.stderr)

    def test_fresh_install_without_base_domain_omits_base_url_and_attachments(self):
        res = self.fx.run('install', TEST_BASE_DOMAIN='')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cfg_text = (self.fx.root / 'etc/ntfy/server.yml').read_text()
        active_lines = [l.strip() for l in cfg_text.splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertFalse(any(l.startswith('base-url:') for l in active_lines))
        self.assertFalse(any(l.startswith('attachment-cache-dir:') for l in active_lines))
        self.assertIn('listen-http: "127.0.0.1:8400"', active_lines)
        self.assertTrue((self.fx.root / 'var/lib/ntfy/attachments').is_dir())

    def test_update_reconciles_base_url_and_attachments_together_without_clobbering_custom(self):
        # Fresh install with NO base domain -> both omitted, pending marker written
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3', TEST_BASE_DOMAIN='').returncode, 0)
        cfg = self.fx.root / 'etc/ntfy/server.yml'
        self.assertIn('# af-managed-base-url: pending', cfg.read_text())
        self.assertNotIn('only listen-http is reconciled', cfg.read_text())
        active_before = [l.strip() for l in cfg.read_text().splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertFalse(any(l.startswith('base-url:') for l in active_before))
        self.assertFalse(any(l.startswith('attachment-cache-dir:') for l in active_before))

        # Update once base domain resolves -> BOTH base-url and attachment-cache-dir reconciled together
        r_now = self.fx.run('update', TEST_VERSION='2.38.4', TEST_BASE_DOMAIN='later.example.test')
        self.assertEqual(r_now.returncode, 0, r_now.stdout + r_now.stderr)
        active_now = [l.strip() for l in cfg.read_text().splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertIn('base-url: "https://ntfy.later.example.test"', active_now)
        self.assertIn(f'attachment-cache-dir: "{self.fx.root}/var/lib/ntfy/attachments"', active_now)

        # Reinstall when base domain changes while both are still AetherFlow-managed -> updates base-url & marker
        r_chg = self.fx.run('reinstall', TEST_VERSION='2.38.4', TEST_BASE_DOMAIN='renamed.example.test')
        self.assertEqual(r_chg.returncode, 0, r_chg.stdout + r_chg.stderr)
        active_chg = [l.strip() for l in cfg.read_text().splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertIn('base-url: "https://ntfy.renamed.example.test"', active_chg)
        self.assertIn('# af-managed-base-url: https://ntfy.renamed.example.test', cfg.read_text())
        self.assertNotIn('base-url: "https://ntfy.later.example.test"', active_chg)

        # Operator customizes base-url to ANOTHER https://ntfy.<other-domain> -> MUST be preserved!
        cfg.write_text(cfg.read_text().replace('base-url: "https://ntfy.renamed.example.test"', 'base-url: "https://ntfy.other.example"'))
        r_ntfy_other = self.fx.run('reinstall', TEST_VERSION='2.38.4', TEST_BASE_DOMAIN='newdomain.example.test')
        self.assertEqual(r_ntfy_other.returncode, 0, r_ntfy_other.stdout + r_ntfy_other.stderr)
        active_other = [l.strip() for l in cfg.read_text().splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertIn('base-url: "https://ntfy.other.example"', active_other)
        self.assertNotIn('https://ntfy.newdomain.example.test', cfg.read_text())

        # Updating when no base domain resolves (or loopback/IP) MUST preserve base-url and never write loopback
        for no_dom in ('', '127.0.0.1', 'localhost'):
            r_nodom = self.fx.run('reinstall', TEST_VERSION='2.38.4', TEST_BASE_DOMAIN=no_dom)
            self.assertEqual(r_nodom.returncode, 0, r_nodom.stdout + r_nodom.stderr)
            active_nodom = [l.strip() for l in cfg.read_text().splitlines() if l.strip() and not l.strip().startswith('#')]
            self.assertIn('base-url: "https://ntfy.other.example"', active_nodom)
            self.assertNotIn('127.0.0.1', '\n'.join(l for l in active_nodom if l.startswith('base-url:')))

        # Operator customizes base-url to a non-ntfy subdomain -> MUST also be preserved
        cfg.write_text(cfg.read_text().replace('https://ntfy.other.example', 'https://push.custom.example'))
        r_cust = self.fx.run('reinstall', TEST_VERSION='2.38.4', TEST_BASE_DOMAIN='other.example.test')
        self.assertEqual(r_cust.returncode, 0, r_cust.stdout + r_cust.stderr)
        active_cust = [l.strip() for l in cfg.read_text().splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertIn('base-url: "https://push.custom.example"', active_cust)
        self.assertNotIn('https://ntfy.other.example.test', cfg.read_text())

        # Operator intentionally removes both base-url and attachment-cache-dir -> MUST NOT be re-added
        stripped_both = '\n'.join(
            l for l in cfg.read_text().splitlines()
            if not l.startswith('base-url:') and not l.startswith('attachment-cache-dir:')
        ) + '\n'
        cfg.write_text(stripped_both)
        r_del_keep_marker = self.fx.run('reinstall', TEST_VERSION='2.38.4', TEST_BASE_DOMAIN='readd.example.test')
        self.assertEqual(r_del_keep_marker.returncode, 0, r_del_keep_marker.stdout + r_del_keep_marker.stderr)
        active_after_del = [l.strip() for l in cfg.read_text().splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertFalse(any(l.startswith('base-url:') for l in active_after_del))
        self.assertFalse(any(l.startswith('attachment-cache-dir:') for l in active_after_del))

        # Operator removes the pending marker on a no-domain install -> MUST NOT add base-url/attachment-cache-dir later
        fx2 = NtfyFixture()
        self.addCleanup(fx2.close)
        self.assertEqual(fx2.run('install', TEST_VERSION='2.38.3', TEST_BASE_DOMAIN='').returncode, 0)
        cfg2 = fx2.root / 'etc/ntfy/server.yml'
        cfg2.write_text('\n'.join(l for l in cfg2.read_text().splitlines() if not l.startswith('# af-managed-base-url:')) + '\n')
        r_no_marker = fx2.run('update', TEST_VERSION='2.38.4', TEST_BASE_DOMAIN='readd.example.test')
        self.assertEqual(r_no_marker.returncode, 0, r_no_marker.stdout + r_no_marker.stderr)
        active2 = [l.strip() for l in cfg2.read_text().splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertFalse(any(l.startswith('base-url:') for l in active2))
        self.assertFalse(any(l.startswith('attachment-cache-dir:') for l in active2))

    def test_update_preserves_operator_config_dbs_and_secrets_and_tightens_db_modes(self):
        # Install v2.38.3
        res1 = self.fx.run('install', TEST_VERSION='2.38.3', AF_APP_PORT='8400')
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')

        # Simulate operator edits and populated cache.db + user.db WAL/SHM/JOURNAL with loose permissions
        cfg = self.fx.root / 'etc/ntfy/server.yml'
        cfg.write_text(cfg.read_text() + 'cache-duration: "48h"\n# operator note\n')
        for name, data in (
            ('cache.db', b'cache-v1'),
            ('cache.db-wal', b'cache-wal-v1'),
            ('cache.db-shm', b'cache-shm-v1'),
            ('cache.db-journal', b'cache-journal-v1'),
            ('user.db-wal', b'user-wal-v1'),
            ('user.db-shm', b'user-shm-v1'),
            ('user.db-journal', b'user-journal-v1'),
        ):
            p = self.fx.root / 'var/lib/ntfy' / name
            p.write_bytes(data)
            p.chmod(0o644)
        (self.fx.root / 'ntfy-invocations.jsonl').unlink(missing_ok=True)

        # Update to v2.38.4 with port change and different MASTER_PASS
        res2 = self.fx.run(
            'update',
            TEST_VERSION='2.38.4',
            AF_APP_PORT='8412',
            MASTER_PASS='different-master-pass',
            AF_CONFIG_PASS='ignored-because-keep-secrets',
            AF_KEEP_EXISTING_SECRETS='1',
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.4')

        cfg_text = cfg.read_text()
        self.assertIn('listen-http: "127.0.0.1:8412"', cfg_text)
        self.assertNotIn('127.0.0.1:8400', cfg_text)
        self.assertIn('cache-duration: "48h"', cfg_text)
        self.assertIn('# operator note', cfg_text)
        self.assertEqual((self.fx.root / 'var/lib/ntfy/cache.db').read_bytes(), b'cache-v1')
        # user.db + -wal/-shm/-journal MUST have been tightened to 0600 BEFORE ntfy user list opened user.db
        invs = [json.loads(l) for l in (self.fx.root / 'ntfy-invocations.jsonl').read_text().splitlines()]
        self.assertEqual([i['subcmd'] for i in invs], ['list'])
        self.assertEqual(invs[0]['auth_file_mode_before'], '0o600')
        self.assertEqual(
            invs[0]['sidecar_modes_before'],
            {'-wal': '0o600', '-shm': '0o600', '-journal': '0o600'},
        )
        # Remaining DB + sidecar files on disk are 0600
        for name in ('user.db', 'cache.db', 'cache.db-wal', 'cache.db-shm', 'cache.db-journal'):
            self.assertEqual((self.fx.root / 'var/lib/ntfy' / name).stat().st_mode & 0o777, 0o600, name)
        # Existing password preserved!
        self.assertEqual(self.fx.ntfy_users(), {'admin': ('initial-master-secret-123', 'admin')})

    def test_symlink_attachments_or_db_refused_without_touching_target(self):
        # Create a separate root-owned victim directory with mode 0700 and sentinel file
        victim_dir = self.fx.root / 'root/victim-dir'
        victim_dir.mkdir(parents=True, exist_ok=True)
        victim_sentinel = victim_dir / 'important.txt'
        victim_sentinel.write_text('untouched\n')
        victim_dir.chmod(0o700)

        # Plant ntfy-owned /var/lib/ntfy with attachments -> symlink to victim_dir
        state_dir = self.fx.root / 'var/lib/ntfy'
        state_dir.mkdir(parents=True, exist_ok=True)
        (state_dir / 'attachments').symlink_to(victim_dir)

        r_sym_dir = self.fx.run('install')
        self.assertNotEqual(r_sym_dir.returncode, 0)
        self.assertEqual(victim_dir.stat().st_mode & 0o777, 0o700)
        self.assertEqual(victim_sentinel.read_text(), 'untouched\n')
        # Ensure no chown ever ran against attachments or victim_dir
        chown_cmds = [c for c in self.fx.logged_commands() if c['cmd'] == 'chown']
        self.assertEqual(chown_cmds, [], f'Unexpected chown before symlink rejection: {chown_cmds}')

        # Also verify symlinked user.db -> victim file is refused and victim file untouched
        (state_dir / 'attachments').unlink()
        victim_file = self.fx.root / 'root/victim-file'
        victim_file.write_text('root-secret\n')
        victim_file.chmod(0o644)
        (state_dir / 'user.db').symlink_to(victim_file)

        r_sym_db = self.fx.run('install')
        self.assertNotEqual(r_sym_db.returncode, 0)
        self.assertEqual(victim_file.stat().st_mode & 0o777, 0o644)
        self.assertEqual(victim_file.read_text(), 'root-secret\n')

        # Pre-planted custom internal subdir symlink (/var/lib/ntfy/nested -> victim_dir) MUST be refused
        # without touching victim_dir mode, owner, or contents
        (state_dir / 'user.db').unlink()
        (self.fx.root / 'commands.jsonl').unlink(missing_ok=True)
        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        (etc_dir / 'server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            'listen-http: "127.0.0.1:8400"\n'
            f'cache-file: "{state_dir}/nested/cache/cache.db"\n'
            f'auth-file: "{state_dir}/user.db"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
        )
        (state_dir / 'nested').symlink_to(victim_dir)
        r_sym_nested = self.fx.run('install')
        self.assertNotEqual(r_sym_nested.returncode, 0)
        self.assertEqual(victim_dir.stat().st_mode & 0o777, 0o700)
        self.assertEqual(victim_sentinel.read_text(), 'untouched\n')
        self.assertFalse((victim_dir / 'cache').exists(), 'Must never create dirs inside symlink target')
        chown_nested = [c for c in self.fx.logged_commands() if c['cmd'] == 'chown']
        self.assertEqual(chown_nested, [], f'Unexpected chown before nested symlink rejection: {chown_nested}')

    def test_unsafe_config_paths_rejected_before_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3').returncode, 0)
        cfg = self.fx.root / 'etc/ntfy/server.yml'
        base_cfg = cfg.read_text()

        unsafe_cases = [
            (f'{self.fx.root}/var/lib/ntfy/../../etc/evil.db', 'Unsafe dot segment in cache-file path'),
            (f'{self.fx.root}/var/lib/ntfy/./cache.db', 'Unsafe dot segment in cache-file path'),
            ('relative/cache.db', 'Non-absolute cache-file path'),
            (f'{self.fx.root}/var/lib/ntfy/my cache.db', 'Unsafe character in cache-file path'),
            (f'{self.fx.root}/var/lib/ntfy/bad%t.db', 'Unsafe character in cache-file path'),
            (f'{self.fx.root}/var/lib/ntfy/bad\'q.db', 'Unsafe character in cache-file path'),
            # Written double-quoted, so the r6 parser refuses the backslash escape before the path check.
            (f'{self.fx.root}/var/lib/ntfy/bad\\slash.db', "Unsupported backslash escape in double-quoted value for 'cache-file'"),
            (f'{self.fx.root}/var/lib/ntfy/bad#hash.db', 'Unsafe character in cache-file path'),
            # C0 control chars (except \t \n \r) are refused globally by the r8 parser before path validation.
            (f'{self.fx.root}/var/lib/ntfy/bad\x07ctrl.db', 'Unsupported control or Unicode line-break character'),
            (f'{self.fx.root}/var/lib/ntfy/bad\x90ctrl.db', 'Unsupported control or Unicode line-break character'),
            ('//etc/passwd', 'Unsafe repeated slash in cache-file path'),
            ('//etc/x.db', 'Unsafe repeated slash in cache-file path'),
            ('/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/etc/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/etc/ntfy/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/etc/sub/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/opt/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/opt/ntfy/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/opt/sub/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/usr/local/share/ntfy/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/home/alice/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/root/sub/cache.db', 'Unsafe cache-file path'),
            ('/bin/sub/cache.db', 'Unsafe cache-file path'),
            ('/sbin/sub/cache.db', 'Unsafe cache-file path'),
            ('/lib/sub/cache.db', 'Unsafe cache-file path'),
            ('/boot/sub/cache.db', 'Unsafe cache-file path'),
            ('/proc/sub/cache.db', 'Unsafe cache-file path'),
            ('/sys/sub/cache.db', 'Unsafe cache-file path'),
            ('/dev/sub/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/tmp/sub/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/var/tmp/sub/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/var/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/var/lib/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/var/log/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/var/www/cache.db', 'Unsafe cache-file path'),
            (f'{self.fx.root}/data/cache.db', 'Unsafe cache-file path'),
        ]
        # Ensure /usr/local/share/ntfy, /home/alice, /var/www, and /data exist so the test proves
        # the prefix/exact-dir check itself rejects them (not a later missing-directory check).
        (self.fx.root / 'usr/local/share/ntfy').mkdir(parents=True, exist_ok=True)
        (self.fx.root / 'home/alice').mkdir(parents=True, exist_ok=True)
        (self.fx.root / 'var/www').mkdir(parents=True, exist_ok=True)
        (self.fx.root / 'data').mkdir(parents=True, exist_ok=True)
        for bad_path, expected_err in unsafe_cases:
            mutated = re.sub(r'(?m)^cache-file:.*$', lambda _, p=bad_path: f'cache-file: "{p}"', base_cfg)
            cfg.write_text(mutated)
            res = self.fx.run('update', TEST_VERSION='2.38.4')
            self.assertNotEqual(res.returncode, 0, f'Expected rejection for unsafe cache-file: {bad_path}')
            self.assertIn(expected_err, res.stdout + res.stderr, f'Missing expected message for {bad_path}')
            self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')

        # Embedded double-quote inside single-quoted path also rejected
        cfg.write_text(re.sub(r'(?m)^cache-file:.*$', lambda _: f"cache-file: '{self.fx.root}/var/lib/ntfy/bad\"q.db'", base_cfg))
        r_dq = self.fx.run('update', TEST_VERSION='2.38.4')
        self.assertNotEqual(r_dq.returncode, 0)
        self.assertIn('Unsafe character in cache-file path', r_dq.stdout + r_dq.stderr)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')

        # Unsafe attachment-cache-dir, log-file, and ban-file paths also rejected before mutation
        for key, bad_val, expected_msgs in (
            ('attachment-cache-dir', f'{self.fx.root}/opt/ntfy/att', ('Unsafe attachment-cache-dir path',)),
            ('attachment-cache-dir', f'{self.fx.root}/tmp/att', ('Unsafe attachment-cache-dir path',)),
            ('attachment-cache-dir', f'{self.fx.root}/home/alice/att', ('Unsafe attachment-cache-dir path',)),
            ('attachment-cache-dir', f'{self.fx.root}/var/www', ('Unsafe attachment-cache-dir path',)),
            ('attachment-cache-dir', f'{self.fx.root}/data', ('Unsafe attachment-cache-dir path',)),
            ('log-file', f'{self.fx.root}/var/log/ntfy.log', ('Unsafe log-file path', '/var/log/ntfy/<file>', 'owned by ntfy')),
            ('ban-file', f'{self.fx.root}/var/log/ntfy-ban.log', ('Unsafe ban-file path', '/var/log/ntfy/<file>', 'owned by ntfy')),
            ('log-file', f'{self.fx.root}/etc/evil.log', ('Unsafe log-file path',)),
        ):
            if key == 'attachment-cache-dir':
                mutated = re.sub(r'(?m)^attachment-cache-dir:.*$', lambda _, k=key, v=bad_val: f'{k}: "{v}"', base_cfg)
            else:
                mutated = base_cfg + f'{key}: "{bad_val}"\n'
            cfg.write_text(mutated)
            r_other = self.fx.run('update', TEST_VERSION='2.38.4')
            self.assertNotEqual(r_other.returncode, 0, f'Expected rejection for unsafe {key}: {bad_val}')
            combined_other = r_other.stdout + r_other.stderr
            for msg in expected_msgs:
                self.assertIn(msg, combined_other, f'Missing expected message {msg!r} for {key}={bad_val}')
            self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')

    def test_postgresql_database_url_refuses_update_before_mutation(self):
        # Fresh install over config containing database-url -> refused before mutation with install-accurate message
        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        cfg = etc_dir / 'server.yml'
        cfg.write_text(
            '# AetherFlow managed ntfy server configuration\n'
            'listen-http: "127.0.0.1:8400"\n'
            'database-url: "postgres://ntfy:pg-super-secret@127.0.0.1:5432/ntfy"\n'
            'auth-default-access: "deny-all"\n'
        )
        r_fresh = self.fx.run('install', TEST_VERSION='2.38.4')
        self.assertNotEqual(r_fresh.returncode, 0)
        combined_fresh = r_fresh.stdout + r_fresh.stderr
        self.assertIn('database-url', combined_fresh)
        self.assertIn('install', combined_fresh)
        self.assertNotIn('update/reinstall', combined_fresh)
        self.assertNotIn('pg-super-secret', combined_fresh)
        self.assertFalse((self.fx.root / 'opt/ntfy').exists())
        cfg.unlink()

        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3').returncode, 0)
        old_bin = (self.fx.root / 'opt/ntfy/ntfy').read_text()
        cfg.write_text(
            '# AetherFlow managed ntfy server configuration\n'
            'listen-http: "127.0.0.1:8400"\n'
            'database-url: "postgres://ntfy:pg-super-secret@127.0.0.1:5432/ntfy"\n'
            'auth-default-access: "deny-all"\n'
        )
        res = self.fx.run('update', TEST_VERSION='2.38.4')
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr
        self.assertIn('database-url', combined)
        self.assertNotIn('pg-super-secret', combined)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')
        self.assertEqual((self.fx.root / 'opt/ntfy/ntfy').read_text(), old_bin)
        self.assertTrue((self.fx.root / 'systemd-state/af-ntfy.active').exists())

        # Quoted empty database-url ("" / '') is valid in altsrc.String and treated as unset (succeeds!)
        for empty_lit in ('""', "''"):
            cfg.write_text(
                '# AetherFlow managed ntfy server configuration\n'
                'listen-http: "127.0.0.1:8400"\n'
                f'database-url: {empty_lit}\n'
                f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
                f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
                'auth-default-access: "deny-all"\n'
            )
            r_empty = self.fx.run('update', TEST_VERSION='2.38.4')
            self.assertEqual(r_empty.returncode, 0, f'Expected database-url: {empty_lit} to be treated as unset: {r_empty.stdout + r_empty.stderr}')

        # Plain YAML null / ~ / empty for database-url MUST be refused pre-mutation (altsrc fails on nil at startup)
        for null_line in ('database-url: null\n', 'database-url: Null\n', 'database-url: NULL\n', 'database-url: ~\n', 'database-url:\n'):
            cfg.write_text(
                '# AetherFlow managed ntfy server configuration\n'
                'listen-http: "127.0.0.1:8400"\n'
                + null_line
                + f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
                + f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
                + 'auth-default-access: "deny-all"\n'
            )
            r_null = self.fx.run('reinstall', TEST_VERSION='2.38.4')
            self.assertNotEqual(r_null.returncode, 0, f'Expected plain null refusal for {null_line!r}')
            combined_null = r_null.stdout + r_null.stderr
            self.assertIn('database-url', combined_null)
            self.assertIn('delete', combined_null.lower())

        # Mixed-case non-null spelling (NuLl) is a literal string in yaml.v2 -> refused as configured database-url
        cfg.write_text(
            '# AetherFlow managed ntfy server configuration\n'
            'listen-http: "127.0.0.1:8400"\n'
            'database-url: NuLl\n'
            f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
            f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "deny-all"\n'
        )
        r_mixed = self.fx.run('reinstall', TEST_VERSION='2.38.4')
        self.assertNotEqual(r_mixed.returncode, 0)
        self.assertIn('PostgreSQL database-url', r_mixed.stdout + r_mixed.stderr)

    def test_custom_local_paths_added_to_rw_paths_s3_skipped_and_webpush_rolled_back(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3').returncode, 0)

        # Sibling /var/lib/ntfy-attachments + external web-push-file + ban-file + log-file
        ext_attach = self.fx.root / 'var/lib/ntfy-attachments'
        ext_webpush_dir = self.fx.root / 'var/cache/ntfy/webpush'
        ext_ban_dir = self.fx.root / 'var/log/ntfy'
        ext_log_dir = self.fx.root / 'var/log/ntfy-custom'
        ext_attach.mkdir(parents=True, exist_ok=True)
        ext_webpush_dir.mkdir(parents=True, exist_ok=True)
        ext_ban_dir.mkdir(parents=True, exist_ok=True)
        ext_log_dir.mkdir(parents=True, exist_ok=True)
        webpush_db = ext_webpush_dir / 'webpush.db'
        webpush_wal = ext_webpush_dir / 'webpush.db-wal'
        webpush_journal = ext_webpush_dir / 'webpush.db-journal'
        webpush_db.write_bytes(b'webpush-before')
        webpush_wal.write_bytes(b'webpush-wal-before')
        webpush_journal.write_bytes(b'webpush-journal-before')
        ban_file = ext_ban_dir / 'ban.log'
        log_file = ext_log_dir / 'ntfy.log'

        cfg = self.fx.root / 'etc/ntfy/server.yml'
        cfg_text = re.sub(
            r'(?m)^attachment-cache-dir:.*$',
            f'attachment-cache-dir: "{ext_attach}"',
            cfg.read_text(),
        )
        cfg_text += f'web-push-file: "{webpush_db}"\nban-file: "{ban_file}"\nlog-file: "{log_file}"\n'
        cfg.write_text(cfg_text)

        # External dir NOT owned by ntfy MUST be refused before mutation and never chowned
        (self.fx.root / 'commands.jsonl').unlink(missing_ok=True)
        r_wrong_owner = self.fx.run('update', TEST_VERSION='2.38.4', TEST_NTFY_UID='99999')
        self.assertNotEqual(r_wrong_owner.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')
        self.assertEqual([c for c in self.fx.logged_commands() if c['cmd'] == 'chown'], [])

        # Successful update adds all four external dirs (including /var/lib/ntfy-attachments and log-file dir) to ReadWritePaths
        r_ok = self.fx.run('update', TEST_VERSION='2.38.4')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        unit_text = (self.fx.root / 'etc/systemd/system/af-ntfy.service').read_text()
        rw_line = next(l for l in unit_text.splitlines() if l.startswith('ReadWritePaths='))
        self.assertIn(str(ext_attach), rw_line)
        self.assertIn(str(ext_webpush_dir), rw_line)
        self.assertIn(str(ext_ban_dir), rw_line)
        self.assertIn(str(ext_log_dir), rw_line)
        self.assertEqual(webpush_db.stat().st_mode & 0o777, 0o600)
        self.assertEqual(webpush_journal.stat().st_mode & 0o777, 0o600)

        # Failed update ACTUALLY MUTATES web-push-file + WAL + JOURNAL during the failed run, then rollback restores original bytes!
        (self.fx.root / 'mutate-on-start.json').write_text(json.dumps({
            str(webpush_db): 'CORRUPTED-WEBPUSH-DURING-FAILED-RUN',
            str(webpush_wal): 'CORRUPTED-WEBPUSH-WAL-DURING-FAILED-RUN',
            str(webpush_journal): 'CORRUPTED-WEBPUSH-JOURNAL-DURING-FAILED-RUN',
        }))
        r_fail = self.fx.run(
            'reinstall',
            TEST_VERSION='2.38.4',
            TEST_FAILURE='readiness',
            AF_READINESS_ATTEMPTS='2',
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertFalse((self.fx.root / 'mutate-on-start.json').exists(), 'Mutation hook must have fired during failed start')
        self.assertEqual(webpush_db.read_bytes(), b'webpush-before')
        self.assertEqual(webpush_wal.read_bytes(), b'webpush-wal-before')
        self.assertEqual(webpush_journal.read_bytes(), b'webpush-journal-before')

        # s3:// attachment-cache-dir must be skipped (neither rejected nor added to ReadWritePaths)
        cfg.write_text(
            re.sub(
                r'(?m)^attachment-cache-dir:.*$',
                'attachment-cache-dir: "s3://KEY:SECRET@my-bucket/ntfy?region=us-east-1"',
                cfg.read_text(),
            )
        )
        r_s3 = self.fx.run('reinstall', TEST_VERSION='2.38.4')
        self.assertEqual(r_s3.returncode, 0, r_s3.stdout + r_s3.stderr)
        unit_s3 = (self.fx.root / 'etc/systemd/system/af-ntfy.service').read_text()
        rw_s3 = next(l for l in unit_s3.splitlines() if l.startswith('ReadWritePaths='))
        self.assertNotIn('s3://', rw_s3)
        self.assertNotIn(str(ext_attach), rw_s3)

    def test_unmanaged_server_yml_adoption_policy(self):
        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        cfg = etc_dir / 'server.yml'

        # 0. Active or enabled upstream ntfy.service (from .deb) -> refused before any mutation
        for state_file in ('ntfy.active', 'ntfy.enabled'):
            marker = self.fx.root / 'systemd-state' / state_file
            marker.touch()
            r_deb = self.fx.run('install')
            marker.unlink()
            self.assertNotEqual(r_deb.returncode, 0, f'Expected refusal when upstream {state_file} exists')
            self.assertIn('ntfy.service', r_deb.stdout + r_deb.stderr)
            self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # 1. Upstream .deb-style unmanaged config (no AetherFlow header, all auth commented out) -> refused by default
        cfg.write_text('# Upstream ntfy server.yml\n# auth-file:\n# auth-default-access: "read-write"\n')
        r_default = self.fx.run('install')
        self.assertNotEqual(r_default.returncode, 0)
        self.assertIn('AF_NTFY_ADOPT_CONFIG=1', r_default.stdout + r_default.stderr)
        self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # 2. Even with AF_NTFY_ADOPT_CONFIG=1, missing auth-file, non-deny-all access, or enable-signup: true -> refused
        r_unsafe_adopt = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
        self.assertNotEqual(r_unsafe_adopt.returncode, 0)
        self.assertIn('auth-file', r_unsafe_adopt.stdout + r_unsafe_adopt.stderr)

        cfg.write_text(
            '# Custom unmanaged config with open access\n'
            f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "read-write"\n'
        )
        r_open_adopt = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
        self.assertNotEqual(r_open_adopt.returncode, 0)

        for bad_signup in ('true', '0', 'f', 'FaLsE', 'fAlSe', 'nO', 'oFf', '"false"', "'false'"):
            cfg.write_text(
                '# Custom unmanaged config with non-YAML-false signup\n'
                f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
                'auth-default-access: "deny-all"\n'
                f'enable-signup: {bad_signup}\n'
            )
            r_signup_adopt = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
            self.assertNotEqual(r_signup_adopt.returncode, 0, f'Expected refusal for enable-signup: {bad_signup}')
            self.assertIn('enable-signup', r_signup_adopt.stdout + r_signup_adopt.stderr)

        # Plain null/empty enable-signup -> refused pre-mutation (altsrc.Bool fails on nil)
        for null_signup in ('null', '~', 'NULL', ''):
            cfg.write_text(
                '# Custom unmanaged config with plain null signup\n'
                f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
                'auth-default-access: "deny-all"\n'
                f'enable-signup: {null_signup}\n'
            )
            r_signup_null = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
            self.assertNotEqual(r_signup_null.returncode, 0, f'Expected refusal for enable-signup: {null_signup!r}')
            self.assertIn('enable-signup', r_signup_null.stdout + r_signup_null.stderr)
            self.assertIn('delete', (r_signup_null.stdout + r_signup_null.stderr).lower())

        # Exact yaml.v2 false spellings (e.g. False, NO, Off, N) are accepted under AF_NTFY_ADOPT_CONFIG=1
        for ok_false in ('False', 'NO', 'Off', 'N'):
            fx_bf = NtfyFixture()
            self.addCleanup(fx_bf.close)
            (fx_bf.root / 'etc/ntfy').mkdir(parents=True, exist_ok=True)
            (fx_bf.root / 'etc/ntfy/server.yml').write_text(
                '# Custom unmanaged config\n'
                f'cache-file: "{fx_bf.root}/var/lib/ntfy/cache.db"\n'
                f'auth-file: "{fx_bf.root}/var/lib/ntfy/user.db"\n'
                'auth-default-access: "deny-all"\n'
                f'enable-signup: {ok_false}\n'
            )
            r_bf = fx_bf.run('install', AF_NTFY_ADOPT_CONFIG='1')
            self.assertEqual(r_bf.returncode, 0, f'Expected yaml.v2 false {ok_false!r} accepted: {r_bf.stdout + r_bf.stderr}')

        # 3. Upstream aliases "deny" and "none" for auth-default-access are accepted when opted in
        for alias in ('deny', 'none'):
            cfg.write_text(
                '# Custom unmanaged config\n'
                f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
                f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
                f'auth-default-access: "{alias}"\n'
                'enable-signup: false\n'
            )
            r_alias = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
            self.assertEqual(r_alias.returncode, 0, r_alias.stdout + r_alias.stderr)
            self.assertIn('listen-http: "127.0.0.1:8400"', cfg.read_text())

        # 4. Lock-based adoption (without AF_NTFY_ADOPT_CONFIG=1) succeeds and logs accurate reason (not AF_NTFY_ADOPT_CONFIG=1)
        install_log = self.fx.root / 'var/log/aetherflow/adopt-lock.log'
        r_lock = self.fx.run('update', LOGFILE=str(install_log))
        self.assertEqual(r_lock.returncode, 0, r_lock.stdout + r_lock.stderr)
        lock_log_text = install_log.read_text()
        self.assertIn('existing installation lock', lock_log_text)
        self.assertNotIn('AF_NTFY_ADOPT_CONFIG=1', lock_log_text)

        # 5. Retained-receipt adoption: remove (DELETE_DATA=false) creates /install/.ntfy.retained, reinstall without AF_NTFY_ADOPT_CONFIG=1 succeeds
        self.assertEqual(self.fx.run('remove', DELETE_DATA='false').returncode, 0)
        self.assertFalse((self.fx.root / 'install/.ntfy.lock').exists())
        self.assertTrue((self.fx.root / 'install/.ntfy.retained').is_file())

        # Symlinked retained receipt MUST be refused
        retained_path = self.fx.root / 'install/.ntfy.retained'
        saved_retained = retained_path.read_text()
        decoy = self.fx.root / 'tmp/decoy-retained'
        decoy.write_text(saved_retained)
        retained_path.unlink()
        retained_path.symlink_to(decoy)
        r_sym_ret = self.fx.run('install')
        self.assertNotEqual(r_sym_ret.returncode, 0)

        # Real regular retained receipt succeeds and logs accurate reason
        retained_path.unlink()
        retained_path.write_text(saved_retained)
        ret_log = self.fx.root / 'var/log/aetherflow/adopt-retained.log'
        r_ret = self.fx.run('install', LOGFILE=str(ret_log))
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
        ret_log_text = ret_log.read_text()
        self.assertIn('existing retained installation receipt', ret_log_text)
        self.assertNotIn('AF_NTFY_ADOPT_CONFIG=1', ret_log_text)

    def test_reinstall_secret_rotation_policy(self):
        self.assertEqual(self.fx.run('install').returncode, 0)

        # AF_KEEP_EXISTING_SECRETS=true with AF_CONFIG_PASS -> must NOT rotate
        r1 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='true', AF_CONFIG_PASS='should-not-apply')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual(self.fx.ntfy_users()['admin'][0], 'initial-master-secret-123')

        # AF_KEEP_EXISTING_SECRETS=0 with EMPTY AF_CONFIG_PASS -> must NOT rotate
        r2 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='', MASTER_PASS='other-master')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(self.fx.ntfy_users()['admin'][0], 'initial-master-secret-123')

        # AF_KEEP_EXISTING_SECRETS=0 with nonempty AF_CONFIG_PASS -> MUST rotate via NTFY_PASSWORD env
        r3 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='rotated-secret-456')
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertEqual(self.fx.ntfy_users()['admin'], ('rotated-secret-456', 'admin'))
        self.assertNotIn('rotated-secret-456', r3.stdout + r3.stderr)
        self.assertNotIn('rotated-secret-456', (self.fx.root / 'ntfy-invocations.jsonl').read_text())

        # AF_FORCE_PASSWORD_ROTATION=1 with empty AF_CONFIG_PASS -> rotates to MASTER_PASS; verify sha256 hash in invocation log
        (self.fx.root / 'ntfy-invocations.jsonl').unlink(missing_ok=True)
        r4 = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='',
            AF_FORCE_PASSWORD_ROTATION='1',
            MASTER_PASS='forced-master-rotation-789',
        )
        self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
        self.assertEqual(self.fx.ntfy_users()['admin'], ('forced-master-rotation-789', 'admin'))
        inv_log_raw = (self.fx.root / 'ntfy-invocations.jsonl').read_text()
        self.assertNotIn('forced-master-rotation-789', inv_log_raw)
        self.assertNotIn('forced-master-rotation-789', r4.stdout + r4.stderr)
        invs = [json.loads(l) for l in inv_log_raw.splitlines()]
        expected_hash = hashlib.sha256(b'forced-master-rotation-789').hexdigest()
        change_pass_invs = [i for i in invs if i['subcmd'] == 'change-pass']
        self.assertEqual(len(change_pass_invs), 1)
        self.assertEqual(change_pass_invs[0]['ntfy_password_sha256'], expected_hash)

        # change-role promotion of an existing non-admin user during rotation
        conn = sqlite3.connect(self.fx.root / 'var/lib/ntfy/user.db')
        conn.execute("INSERT INTO user(username, password, role) VALUES ('bob', 'old-bob-pass', 'user')")
        conn.commit()
        conn.close()
        (self.fx.root / 'ntfy-invocations.jsonl').unlink(missing_ok=True)
        r5 = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_USER='bob',
            AF_CONFIG_PASS='promoted-bob-secret',
        )
        self.assertEqual(r5.returncode, 0, r5.stdout + r5.stderr)
        self.assertEqual(self.fx.ntfy_users()['bob'], ('promoted-bob-secret', 'admin'))
        r5_invs = [json.loads(l) for l in (self.fx.root / 'ntfy-invocations.jsonl').read_text().splitlines()]
        change_role_invs = [i for i in r5_invs if i['subcmd'] == 'change-role']
        self.assertEqual(len(change_role_invs), 1)
        self.assertFalse(change_role_invs[0]['has_ntfy_password'])

    def test_checksum_mismatch_and_missing_digest_fail_before_mutation(self):
        # First install valid v2.38.3
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3').returncode, 0)
        old_bin = (self.fx.root / 'opt/ntfy/ntfy').read_text()

        # Bad GitHub asset digest -> fail closed, no mutation, service remains active
        r_bad = self.fx.run('update', TEST_VERSION='2.38.4', TEST_DIGEST_MODE='bad_release_json')
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')
        self.assertEqual((self.fx.root / 'opt/ntfy/ntfy').read_text(), old_bin)
        self.assertTrue((self.fx.root / 'systemd-state/af-ntfy.active').exists())

        # Missing digest + missing checksums.txt -> fail closed
        r_missing = self.fx.run('update', TEST_VERSION='2.38.4', TEST_DIGEST_MODE='missing_digest')
        self.assertNotEqual(r_missing.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')

        # Bad checksums.txt -> fail closed
        r_bad_txt = self.fx.run('update', TEST_VERSION='2.38.4', TEST_DIGEST_MODE='bad_checksums_txt')
        self.assertNotEqual(r_bad_txt.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')

        # Valid checksums.txt fallback -> succeeds
        r_ok_txt = self.fx.run('update', TEST_VERSION='2.38.4', TEST_DIGEST_MODE='checksums_txt')
        self.assertEqual(r_ok_txt.returncode, 0, r_ok_txt.stdout + r_ok_txt.stderr)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.4')

    def test_downgrade_refused_unless_explicitly_allowed(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.4').returncode, 0)
        r_deny = self.fx.run('update', TEST_VERSION='2.38.3', AF_TARGET_VERSION='2.38.3')
        self.assertNotEqual(r_deny.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.4')

        r_allow = self.fx.run('update', TEST_VERSION='2.38.3', AF_TARGET_VERSION='2.38.3', AF_ALLOW_DOWNGRADE='1')
        self.assertEqual(r_allow.returncode, 0, r_allow.stdout + r_allow.stderr)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')

    def test_failed_activation_rolls_back_binary_config_sqlite_and_fresh_dirs_user(self):
        # Fresh install failure (even if a hot -journal is created on start!) leaves no lock, no binary,
        # no config, no leftover journal, and cleans up newly created empty dirs & user
        (self.fx.root / 'mutate-on-start.json').write_text(json.dumps({
            str(self.fx.root / 'var/lib/ntfy/user.db-journal'): 'HOT-FRESH-USER-JOURNAL',
            str(self.fx.root / 'var/lib/ntfy/cache.db-journal'): 'HOT-FRESH-CACHE-JOURNAL',
        }))
        r_fresh_fail = self.fx.run('install', TEST_FAILURE='readiness', AF_READINESS_ATTEMPTS='2')
        self.assertNotEqual(r_fresh_fail.returncode, 0)
        self.assertFalse((self.fx.root / 'mutate-on-start.json').exists(), 'Mutation hook must have fired on fresh fail')
        self.assertFalse((self.fx.root / 'install/.ntfy.lock').exists())
        self.assertFalse((self.fx.root / 'opt/ntfy').exists())
        self.assertFalse((self.fx.root / 'etc/ntfy/server.yml').exists())
        self.assertFalse((self.fx.root / 'etc/ntfy').exists())
        self.assertFalse((self.fx.root / 'var/lib/ntfy').exists())
        self.assertFalse((self.fx.root / 'users/ntfy').exists())
        self.assertFalse((self.fx.root / 'usr/local/bin/ntfy').exists())

        # Now do a healthy v2.38.3 install
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3', AF_APP_PORT='8400').returncode, 0)
        old_bin = (self.fx.root / 'opt/ntfy/ntfy').read_text()
        old_cfg = (self.fx.root / 'etc/ntfy/server.yml').read_text()
        cache_db = self.fx.root / 'var/lib/ntfy/cache.db'
        cache_wal = self.fx.root / 'var/lib/ntfy/cache.db-wal'
        cache_shm = self.fx.root / 'var/lib/ntfy/cache.db-shm'
        cache_journal = self.fx.root / 'var/lib/ntfy/cache.db-journal'
        user_wal = self.fx.root / 'var/lib/ntfy/user.db-wal'
        user_shm = self.fx.root / 'var/lib/ntfy/user.db-shm'
        user_journal = self.fx.root / 'var/lib/ntfy/user.db-journal'
        cache_db.write_bytes(b'cache-before')
        cache_wal.write_bytes(b'cache-wal-before')
        cache_shm.write_bytes(b'cache-shm-before')
        cache_journal.write_bytes(b'cache-journal-before')
        user_wal.write_bytes(b'user-wal-before')
        user_shm.write_bytes(b'user-shm-before')
        user_journal.write_bytes(b'user-journal-before')

        # Attempt update to v2.38.4 with port change + password rotation + mutated -journal that fails readiness!
        (self.fx.root / 'mutate-on-start.json').write_text(json.dumps({
            str(cache_journal): 'CORRUPTED-CACHE-JOURNAL',
            str(user_journal): 'CORRUPTED-USER-JOURNAL',
        }))
        r_fail = self.fx.run(
            'update',
            TEST_VERSION='2.38.4',
            AF_APP_PORT='8499',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotated-during-failed-update',
            TEST_FAILURE='readiness',
            AF_READINESS_ATTEMPTS='2',
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertFalse((self.fx.root / 'mutate-on-start.json').exists())

        # Verify full rollback of binary, receipt, server.yml, user.db, cache.db, WAL/SHM/JOURNAL, user, and active service
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')
        self.assertEqual((self.fx.root / 'opt/ntfy/ntfy').read_text(), old_bin)
        self.assertEqual((self.fx.root / 'etc/ntfy/server.yml').read_text(), old_cfg)
        self.assertEqual(cache_db.read_bytes(), b'cache-before')
        self.assertEqual(cache_wal.read_bytes(), b'cache-wal-before')
        self.assertEqual(cache_shm.read_bytes(), b'cache-shm-before')
        self.assertEqual(cache_journal.read_bytes(), b'cache-journal-before')
        self.assertEqual(user_wal.read_bytes(), b'user-wal-before')
        self.assertEqual(user_shm.read_bytes(), b'user-shm-before')
        self.assertEqual(user_journal.read_bytes(), b'user-journal-before')
        self.assertEqual(self.fx.ntfy_users(), {'admin': ('initial-master-secret-123', 'admin')})
        self.assertTrue((self.fx.root / 'users/ntfy').exists())
        self.assertTrue((self.fx.root / 'systemd-state/af-ntfy.active').exists())

        # Also verify a stale hot -journal created during a failed update (when none existed before) is REMOVED on rollback
        cache_journal.unlink(missing_ok=True)
        user_journal.unlink(missing_ok=True)
        (self.fx.root / 'mutate-on-start.json').write_text(json.dumps({
            str(cache_journal): 'STALE-HOT-CACHE-JOURNAL',
            str(user_journal): 'STALE-HOT-USER-JOURNAL',
        }))
        r_hot = self.fx.run('update', TEST_VERSION='2.38.4', TEST_FAILURE='readiness', AF_READINESS_ATTEMPTS='2')
        self.assertNotEqual(r_hot.returncode, 0)
        self.assertFalse((self.fx.root / 'mutate-on-start.json').exists())
        self.assertFalse(cache_journal.exists(), 'Stale hot cache.db-journal must be removed on rollback')
        self.assertFalse(user_journal.exists(), 'Stale hot user.db-journal must be removed on rollback')

    def test_retained_uninstall_and_delete_data_purge(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3').returncode, 0)
        self.assertEqual(self.fx.run('update', TEST_VERSION='2.38.4').returncode, 0)
        (self.fx.root / 'var/lib/ntfy/operator-data.sentinel').write_text('keep-me\n')

        # Retained uninstall (default DELETE_DATA=false)
        r_ret = self.fx.run('remove', DELETE_DATA='false')
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
        self.assertFalse((self.fx.root / 'etc/systemd/system/af-ntfy.service').exists())
        self.assertFalse((self.fx.root / 'opt/ntfy').exists())
        self.assertFalse((self.fx.root / 'usr/local/bin/ntfy').exists())
        self.assertFalse((self.fx.root / 'install/.ntfy.lock').exists())
        self.assertTrue((self.fx.root / 'install/.ntfy.retained').exists())
        # Persistent data, config, and system user retained
        self.assertTrue((self.fx.root / 'var/lib/ntfy/operator-data.sentinel').exists())
        self.assertTrue((self.fx.root / 'var/lib/ntfy/user.db').exists())
        self.assertTrue((self.fx.root / 'etc/ntfy/server.yml').exists())
        self.assertTrue((self.fx.root / 'users/ntfy').exists())

        # Reinstall after retained uninstall preserves data + secrets
        r_re = self.fx.run('install', TEST_VERSION='2.38.4')
        self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)
        self.assertTrue((self.fx.root / 'var/lib/ntfy/operator-data.sentinel').exists())
        self.assertEqual(self.fx.ntfy_users(), {'admin': ('initial-master-secret-123', 'admin')})

        # Full purge (DELETE_DATA=true)
        r_purge = self.fx.run('remove', DELETE_DATA='true')
        self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
        self.assertFalse((self.fx.root / 'opt/ntfy').exists())
        self.assertFalse(list((self.fx.root / 'opt').glob('ntfy.af-backup.*')))
        self.assertFalse((self.fx.root / 'var/lib/ntfy').exists())
        self.assertFalse((self.fx.root / 'etc/ntfy').exists())
        self.assertFalse((self.fx.root / 'users/ntfy').exists())
        self.assertFalse((self.fx.root / 'install/.ntfy.lock').exists())
        self.assertFalse((self.fx.root / 'install/.ntfy.retained').exists())

    def test_remover_does_not_traverse_symlinked_opt_ntfy(self):
        victim = self.fx.root / 'var/lib/unrelated-app'
        victim.mkdir(parents=True, exist_ok=True)
        victim_receipt = victim / '.af-version'
        victim_receipt.write_text('9.9.9\n')
        (self.fx.root / 'opt/ntfy').symlink_to(victim)

        res = self.fx.run('remove', DELETE_DATA='false')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse((self.fx.root / 'opt/ntfy').is_symlink())
        self.assertTrue(victim_receipt.exists())
        self.assertEqual(victim_receipt.read_text(), '9.9.9\n')

    def test_unmanaged_usr_local_bin_ntfy_is_never_clobbered(self):
        unmanaged = self.fx.root / 'usr/local/bin/ntfy'
        unmanaged.write_text('#!/bin/sh\necho custom\n')
        unmanaged.chmod(0o755)

        self.assertEqual(self.fx.run('install').returncode, 0)
        self.assertFalse(unmanaged.is_symlink())
        self.assertIn('echo custom', unmanaged.read_text())

        self.assertEqual(self.fx.run('remove', DELETE_DATA='true').returncode, 0)
        self.assertTrue(unmanaged.is_file())
        self.assertIn('echo custom', unmanaged.read_text())

    def test_port_validation_bind_address_and_wildcard_readiness_probes(self):
        for bad_port in ('80', '1023', '65536', 'notaport'):
            r = self.fx.run('install', AF_APP_PORT=bad_port)
            self.assertNotEqual(r.returncode, 0, f'Expected failure for port {bad_port}')

        # Malformed AF_BIND_ADDRESS values (host:port, unbalanced brackets, zone IDs, bad IPs) rejected before mutation
        for bad_bind in (
            '127.0.0.1:8400',
            'localhost:8400',
            '[::1]:8400',
            '[::1',
            '::1]',
            '[[::1]]',
            '[127.0.0.1]',
            'fe80::1%eth0',
            '[fe80::1%eth0]',
            '999.999.999.999',
            'bad host',
        ):
            r_bad_bind = self.fx.run('install', AF_BIND_ADDRESS=bad_bind)
            self.assertNotEqual(r_bad_bind.returncode, 0, f'Expected failure for AF_BIND_ADDRESS={bad_bind}')
            self.assertIn('Invalid AF_BIND_ADDRESS value', r_bad_bind.stdout + r_bad_bind.stderr)
            self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # Wildcard IPv4 0.0.0.0 must probe 127.0.0.1
        r_v4_any = self.fx.run('install', AF_APP_PORT='8401', AF_BIND_ADDRESS='0.0.0.0')
        self.assertEqual(r_v4_any.returncode, 0, r_v4_any.stdout + r_v4_any.stderr)
        self.assertIn('listen-http: "0.0.0.0:8401"', (self.fx.root / 'etc/ntfy/server.yml').read_text())
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertEqual(probes[-1]['url'], 'http://127.0.0.1:8401/v1/health')

        # Wildcard IPv6 :: and [::] must probe BOTH [::1] AND 127.0.0.1 (Apache gateway proxies to 127.0.0.1:<port>)
        for v6_wild in ('::', '[::]'):
            (self.fx.root / 'readiness-probes.jsonl').unlink(missing_ok=True)
            r_v6_any = self.fx.run('reinstall', AF_APP_PORT='8402', AF_BIND_ADDRESS=v6_wild)
            self.assertEqual(r_v6_any.returncode, 0, r_v6_any.stdout + r_v6_any.stderr)
            self.assertIn('listen-http: "[::]:8402"', (self.fx.root / 'etc/ntfy/server.yml').read_text())
            probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
            urls = [p['url'] for p in probes]
            self.assertIn('http://[::1]:8402/v1/health', urls)
            self.assertIn('http://127.0.0.1:8402/v1/health', urls)

        # Dual-stack [::] where 127.0.0.1 is NOT reachable (e.g. bindv6only=1) MUST fail readiness & roll back
        r_v6_no_v4 = self.fx.run(
            'reinstall',
            AF_APP_PORT='8403',
            AF_BIND_ADDRESS='::',
            TEST_FAILURE='readiness_ipv4_only',
            AF_READINESS_ATTEMPTS='1',
        )
        self.assertNotEqual(r_v6_no_v4.returncode, 0)
        self.assertIn('listen-http: "[::]:8402"', (self.fx.root / 'etc/ntfy/server.yml').read_text())

        # Gateway-unreachable binds (::1, [::1], LAN IP, 127.0.0.2, non-localhost hostname) MUST be refused by default
        for unreachable_bind in ('::1', '[::1]', '192.168.1.50', '127.0.0.2', 'ntfy.internal'):
            r_unreach = self.fx.run('reinstall', AF_APP_PORT='8400', AF_BIND_ADDRESS=unreachable_bind)
            self.assertNotEqual(r_unreach.returncode, 0, f'Expected refusal for unreachable bind {unreachable_bind}')
            self.assertIn('AF_ALLOW_NON_GATEWAY_BIND', r_unreach.stdout + r_unreach.stderr)

        # Explicit AF_ALLOW_NON_GATEWAY_BIND=1 allows ::1, [::1], and LAN IP with a warning
        for v6_lo in ('::1', '[::1]'):
            bind_log = self.fx.root / 'var/log/aetherflow/allow-v6.log'
            bind_log.unlink(missing_ok=True)
            r_v6 = self.fx.run(
                'reinstall',
                AF_APP_PORT='8400',
                AF_BIND_ADDRESS=v6_lo,
                AF_ALLOW_NON_GATEWAY_BIND='1',
                LOGFILE=str(bind_log),
            )
            self.assertEqual(r_v6.returncode, 0, r_v6.stdout + r_v6.stderr)
            self.assertIn('listen-http: "[::1]:8400"', (self.fx.root / 'etc/ntfy/server.yml').read_text())
            self.assertIn('AF_ALLOW_NON_GATEWAY_BIND', bind_log.read_text())

    def test_logfile_override_honored_in_install_and_remove(self):
        custom_install_log = self.fx.root / 'var/log/aetherflow/custom-install.log'
        custom_remove_log = self.fx.root / 'var/log/aetherflow/custom-remove.log'
        r_in = self.fx.run('install', LOGFILE=str(custom_install_log))
        self.assertEqual(r_in.returncode, 0, r_in.stdout + r_in.stderr)
        self.assertTrue(custom_install_log.exists())
        r_rm = self.fx.run('remove', DELETE_DATA='true', LOGFILE=str(custom_remove_log))
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertTrue(custom_remove_log.exists())

    def test_flat_archive_layout_and_arm64_architecture(self):
        self.fx.build_release('2.38.4', arch='linux_arm64', wrapped=False)
        res = self.fx.run('install', TEST_ARCH='arm64')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.4')
        cmds = (self.fx.root / 'commands.jsonl').read_text()
        self.assertIn('ntfy_2.38.4_linux_arm64.tar.gz', cmds)

    def test_non_db_sqlite_names_wal_shm_rolled_back_after_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3').returncode, 0)
        cfg = self.fx.root / 'etc/ntfy/server.yml'
        cache_sq = self.fx.root / 'var/lib/ntfy/cache.sqlite'
        auth_sq = self.fx.root / 'var/lib/ntfy/user.sqlite3'
        shutil.copyfile(self.fx.root / 'var/lib/ntfy/user.db', auth_sq)
        auth_sq_before = auth_sq.read_bytes()
        cache_sq.write_bytes(b'cache-sqlite-before')
        cache_wal = self.fx.root / 'var/lib/ntfy/cache.sqlite-wal'
        cache_shm = self.fx.root / 'var/lib/ntfy/cache.sqlite-shm'
        cache_journal = self.fx.root / 'var/lib/ntfy/cache.sqlite-journal'
        auth_wal = self.fx.root / 'var/lib/ntfy/user.sqlite3-wal'
        auth_shm = self.fx.root / 'var/lib/ntfy/user.sqlite3-shm'
        auth_journal = self.fx.root / 'var/lib/ntfy/user.sqlite3-journal'
        cache_wal.write_bytes(b'cache-sqlite-wal-before')
        cache_shm.write_bytes(b'cache-sqlite-shm-before')
        cache_journal.write_bytes(b'cache-sqlite-journal-before')
        auth_wal.write_bytes(b'user-sqlite3-wal-before')
        auth_shm.write_bytes(b'user-sqlite3-shm-before')
        auth_journal.write_bytes(b'user-sqlite3-journal-before')

        cfg_text = re.sub(r'(?m)^cache-file:.*$', f'cache-file: "{cache_sq}"', cfg.read_text())
        cfg_text = re.sub(r'(?m)^auth-file:.*$', f'auth-file: "{auth_sq}"', cfg_text)
        cfg.write_text(cfg_text)

        (self.fx.root / 'mutate-on-start.json').write_text(json.dumps({
            str(cache_sq): 'CORRUPTED-CACHE-SQLITE',
            str(cache_wal): 'CORRUPTED-CACHE-WAL',
            str(cache_shm): 'CORRUPTED-CACHE-SHM',
            str(cache_journal): 'CORRUPTED-CACHE-JOURNAL',
            str(auth_sq): 'CORRUPTED-AUTH-SQLITE',
            str(auth_wal): 'CORRUPTED-AUTH-WAL',
            str(auth_shm): 'CORRUPTED-AUTH-SHM',
            str(auth_journal): 'CORRUPTED-AUTH-JOURNAL',
        }))
        r_fail = self.fx.run('update', TEST_VERSION='2.38.4', TEST_FAILURE='readiness', AF_READINESS_ATTEMPTS='2')
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertFalse((self.fx.root / 'mutate-on-start.json').exists(), 'Mutation hook must have fired')
        self.assertEqual(cache_sq.read_bytes(), b'cache-sqlite-before')
        self.assertEqual(cache_wal.read_bytes(), b'cache-sqlite-wal-before')
        self.assertEqual(cache_shm.read_bytes(), b'cache-sqlite-shm-before')
        self.assertEqual(cache_journal.read_bytes(), b'cache-sqlite-journal-before')
        self.assertEqual(auth_sq.read_bytes(), auth_sq_before)
        self.assertEqual(auth_wal.read_bytes(), b'user-sqlite3-wal-before')
        self.assertEqual(auth_shm.read_bytes(), b'user-sqlite3-shm-before')
        self.assertEqual(auth_journal.read_bytes(), b'user-sqlite3-journal-before')

    def test_yaml_block_scalars_refused_fail_closed_before_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3', AF_APP_PORT='8400').returncode, 0)
        cfg = self.fx.root / 'etc/ntfy/server.yml'
        ext_dir = self.fx.root / 'var/cache/ntfy/block-scalar-ext'
        ext_dir.mkdir(parents=True, exist_ok=True)
        ext_cache = ext_dir / 'cache.db'
        ext_cache.write_bytes(b'keep-block-scalar-ext')

        # 1. Tab in indentation of an opaque block scalar MUST be refused pre-mutation and abort remover purge
        tab_block_scalar = (
            'auth-startup-queries: |\n'
            '  -- SQL comment mentioning fake keys:\n'
            '  database-url: "postgres://ignored/fake"\n'
            '  cache-file: "/etc/evil.db"\n'
            '  listen-http: "0.0.0.0:1"\n'
            '  base-url: "https://ntfy.evil.example"\n'
            '\tattachment-cache-dir: "/opt/ntfy/evil"\n'
        )
        base_cfg = re.sub(r'(?m)^cache-file:.*$', f'cache-file: "{ext_cache}"', cfg.read_text())
        mutated_cfg = base_cfg + tab_block_scalar
        cfg.write_text(mutated_cfg)

        res = self.fx.run('update', TEST_VERSION='2.38.4', AF_APP_PORT='8420', TEST_BASE_DOMAIN='updated.example.test')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn('tab indentation', (res.stdout + res.stderr).lower())
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')
        self.assertEqual(cfg.read_text(), mutated_cfg)

        # 2. Non-opaque keys MUST keep refusing block scalars pre-mutation
        for non_opaque_snippet in (
            'behind-proxy: |\n  true\n',
            'smtp-sender-from: >-\n  ntfy@example.test\n',
            'web-root: |-\n  app\n',
        ):
            cfg.write_text(base_cfg + non_opaque_snippet)
            r_no = self.fx.run('update', TEST_VERSION='2.38.4')
            self.assertNotEqual(r_no.returncode, 0, f'Non-opaque block scalar must be refused: {non_opaque_snippet!r}')
            self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')

        # 3. Opaque keys (cache-startup-queries, auth-startup-queries, web-push-startup-queries, twilio-call-format)
        #    with space-indented block scalars MUST be accepted; indented fake keys are content, while a col-0
        #    line ends the scalar and is parsed normally.
        opaque_with_hidden_and_col0 = (
            base_cfg
            + 'cache-startup-queries: |\n'
            + '  pragma journal_mode = WAL;\n'
            + '  listen-http: "0.0.0.0:1"\n'
            + '  enable-signup: true\n'
            + 'listen-https: ":443"\n'
        )
        # Managed reinstall with hidden indented keys + col-0 listen-https after block scalar:
        # succeeds, preserves hidden block-scalar content and col-0 listen-https, reconciles only top-level listen-http
        cfg.write_text(opaque_with_hidden_and_col0)
        r_hidden_col0 = self.fx.run('reinstall', TEST_VERSION='2.38.3', AF_APP_PORT='8419')
        self.assertEqual(r_hidden_col0.returncode, 0, r_hidden_col0.stdout + r_hidden_col0.stderr)
        hidden_col0_text = cfg.read_text()
        self.assertIn('listen-http: "127.0.0.1:8419"', hidden_col0_text)
        self.assertIn('  listen-http: "0.0.0.0:1"', hidden_col0_text)
        self.assertIn('  enable-signup: true', hidden_col0_text)
        self.assertIn('\nlisten-https: ":443"\n', hidden_col0_text)

        # Col-0 listen-https after opaque block scalar MUST be parsed and caught on unmanaged adoption
        fx_col0 = NtfyFixture()
        self.addCleanup(fx_col0.close)
        (fx_col0.root / 'etc/ntfy').mkdir(parents=True, exist_ok=True)
        (fx_col0.root / 'etc/ntfy/server.yml').write_text(
            f'cache-file: "{fx_col0.root}/var/lib/ntfy/cache.db"\n'
            f'auth-file: "{fx_col0.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
            'cache-startup-queries: |\n'
            '  pragma journal_mode = WAL;\n'
            '  -- indented key is content:\n'
            '  listen-http: "0.0.0.0:1"\n'
            '\n'
            'listen-https: ":443"\n'
        )
        r_col0 = fx_col0.run('install', AF_NTFY_ADOPT_CONFIG='1')
        self.assertNotEqual(r_col0.returncode, 0)
        self.assertIn('listen-https', r_col0.stdout + r_col0.stderr)

        # Valid opaque block scalars on managed update succeed, preserve indented content, and reconcile top-level listen-http
        valid_opaque_cfg = (
            base_cfg
            + 'cache-startup-queries: |\n'
            + '  pragma journal_mode = WAL;\n'
            + '  pragma synchronous = normal;\n'
            + '  pragma temp_store = memory;\n'
            + '  pragma busy_timeout = 15000;\n'
            + '  -- indented listen-http is opaque content, never rewritten:\n'
            + '  listen-http: "0.0.0.0:1"\n'
            + '\n'
            + 'twilio-call-format: >-\n'
            + '  <Response>\n'
            + '    <Say>Message on {{.Topic}}</Say>\n'
            + '  </Response>\n'
        )
        cfg.write_text(valid_opaque_cfg)
        r_opaque_ok = self.fx.run('update', TEST_VERSION='2.38.4', AF_APP_PORT='8420')
        self.assertEqual(r_opaque_ok.returncode, 0, r_opaque_ok.stdout + r_opaque_ok.stderr)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.4')
        updated_text = cfg.read_text()
        self.assertIn('listen-http: "127.0.0.1:8420"', updated_text)
        self.assertIn('  listen-http: "0.0.0.0:1"', updated_text)

        # 4. Remover aborts external purge plan on tab-indented block scalar, retaining ext_cache;
        #    on valid opaque block scalar, remover parses col-0 cache-file normally and purges ext_cache!
        cfg.write_text(mutated_cfg)
        rm_log = self.fx.root / 'var/log/aetherflow/rm-block-scalar.log'
        r_rm = self.fx.run('remove', DELETE_DATA='true', LOGFILE=str(rm_log))
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertTrue(ext_cache.exists(), 'Remover must abort external purge plan on tab-indented block scalar')
        self.assertIn('aborting external purge plan', rm_log.read_text())

        fx_rm_ok = NtfyFixture()
        self.addCleanup(fx_rm_ok.close)
        self.assertEqual(fx_rm_ok.run('install').returncode, 0)
        ok_ext_dir = fx_rm_ok.root / 'var/cache/ntfy/opaque-rm-ext'
        ok_ext_dir.mkdir(parents=True, exist_ok=True)
        ok_ext_cache = ok_ext_dir / 'cache.db'
        ok_ext_cache.write_bytes(b'purge-me-after-opaque-block')
        (fx_rm_ok.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            'cache-startup-queries: |2\n'
            '  pragma journal_mode = WAL;\n'
            f'cache-file: "{ok_ext_cache}"\n'
        )
        r_rm_ok = fx_rm_ok.run('remove', DELETE_DATA='true')
        self.assertEqual(r_rm_ok.returncode, 0, r_rm_ok.stdout + r_rm_ok.stderr)
        self.assertFalse(ok_ext_cache.exists(), 'Remover must parse col-0 cache-file after valid opaque block scalar')

        # 5. Indented cache-file: inside an opaque block scalar MUST NOT be treated as a top-level path or purged
        fx_rm_ind = NtfyFixture()
        self.addCleanup(fx_rm_ind.close)
        self.assertEqual(fx_rm_ind.run('install').returncode, 0)
        decoy_ext_dir = fx_rm_ind.root / 'var/cache/ntfy/opaque-indented-decoy'
        decoy_ext_dir.mkdir(parents=True, exist_ok=True)
        decoy_ext_cache = decoy_ext_dir / 'cache.db'
        decoy_ext_cache.write_bytes(b'do-not-purge-indented-cache-file')
        (fx_rm_ind.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            'cache-startup-queries: |\n'
            '  pragma journal_mode = WAL;\n'
            f'  cache-file: "{decoy_ext_cache}"\n'
        )
        r_rm_ind = fx_rm_ind.run('remove', DELETE_DATA='true')
        self.assertEqual(r_rm_ind.returncode, 0, r_rm_ind.stdout + r_rm_ind.stderr)
        self.assertTrue(
            decoy_ext_cache.exists(),
            'Remover must NOT purge an indented cache-file: inside an opaque block scalar',
        )

    def test_large_release_json_over_128kib_avoids_e2big(self):
        # >140 KiB release JSON exceeds Linux MAX_ARG_STRLEN (128 KiB) if accidentally exported
        res = self.fx.run('install', TEST_RELEASE_JSON_PADDING_BYTES='150000')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.4')
        invs = [json.loads(l) for l in (self.fx.root / 'ntfy-invocations.jsonl').read_text().splitlines()]
        self.assertTrue(invs and all(not inv['has_release_json'] for inv in invs))

    def test_underscore_hyphen_master_user_and_admin_verification_rollback(self):
        # AetherFlow MASTER_USER matches ^[a-z_][a-z0-9_-]{0,31}$ — test _user-
        res = self.fx.run('install', MASTER_USER='_user-')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.fx.ntfy_users(), {'_user-': ('initial-master-secret-123', 'admin')})
        self.assertTrue((self.fx.root / 'install/.ntfy.lock').exists())

        # Fresh install where mock `ntfy user add` silently fails to create admin -> `ntfy user list` catches & rolls back
        for bad_mode in ('silent_skip_add', 'demote_add_to_user'):
            fx2 = NtfyFixture()
            self.addCleanup(fx2.close)
            (fx2.root / '.mock-ntfy-mode').write_text(bad_mode)
            r_bad = fx2.run('install', MASTER_USER='_user-')
            self.assertNotEqual(r_bad.returncode, 0, f'Expected verification failure for {bad_mode}')
            self.assertIn('ntfy user list', r_bad.stdout + r_bad.stderr)
            self.assertFalse((fx2.root / 'install/.ntfy.lock').exists())
            self.assertFalse((fx2.root / 'opt/ntfy').exists())
            self.assertFalse((fx2.root / 'var/lib/ntfy').exists())

    def test_password_over_72_utf8_bytes_rejected_before_mutation(self):
        # 73-byte ASCII password -> rejected before mutation on fresh install
        r_ascii = self.fx.run('install', MASTER_PASS='a' * 73)
        self.assertNotEqual(r_ascii.returncode, 0)
        self.assertIn('72', r_ascii.stdout + r_ascii.stderr)
        self.assertFalse((self.fx.root / 'opt/ntfy').exists())
        self.assertEqual([c for c in self.fx.logged_commands() if c['cmd'] in ('apt-get', 'curl')], [])

        # 25 chars * 3 UTF-8 bytes each = 75 bytes (> 72 bytes despite len == 25) -> rejected before mutation
        r_utf8 = self.fx.run('install', MASTER_PASS='€' * 25)
        self.assertNotEqual(r_utf8.returncode, 0)
        self.assertIn('72', r_utf8.stdout + r_utf8.stderr)
        self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # Exact 72-byte UTF-8 password (24 * 3 bytes) -> accepted
        r_ok = self.fx.run('install', MASTER_PASS='€' * 24)
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)

        # Rotation with >72-byte password -> rejected before mutation
        (self.fx.root / 'commands.jsonl').unlink(missing_ok=True)
        r_rot = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='b' * 73)
        self.assertNotEqual(r_rot.returncode, 0)
        self.assertIn('72', r_rot.stdout + r_rot.stderr)
        self.assertEqual([c for c in self.fx.logged_commands() if c['cmd'] in ('apt-get', 'curl')], [])

    def test_custom_bind_address_retained_and_readiness_attempts_validated(self):
        # Invalid AF_READINESS_ATTEMPTS rejected before mutation
        for bad_att in ('0', '01', '3601', '-1', 'abc', '99999'):
            r_att = self.fx.run('install', AF_READINESS_ATTEMPTS=bad_att)
            self.assertNotEqual(r_att.returncode, 0, f'Expected rejection for AF_READINESS_ATTEMPTS={bad_att}')
            self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # Install with custom bind address 0.0.0.0 and AF_READINESS_ATTEMPTS set -> MUST probe ONLY ONCE (no double wait_for_service_ready)
        (self.fx.root / 'readiness-probes.jsonl').unlink(missing_ok=True)
        (self.fx.root / '.mock-ntfy-mode').write_text('list_stderr_note')
        custom_log = self.fx.root / 'var/log/aetherflow/single-probe.log'
        r1 = self.fx.run(
            'install',
            TEST_VERSION='2.38.3',
            AF_APP_PORT='8400',
            AF_BIND_ADDRESS='0.0.0.0',
            AF_READINESS_ATTEMPTS='5',
            LOGFILE=str(custom_log),
        )
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertIn('listen-http: "0.0.0.0:8400"', (self.fx.root / 'etc/ntfy/server.yml').read_text())
        probes_r1 = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertEqual(len(probes_r1), 1, f'Expected single wait_for_service_ready call, got {probes_r1}')
        # Verify ntfy user list stderr was routed to LOGFILE via af_logged_stderr without breaking verification
        self.assertIn('ntfy-list-diagnostic-stderr', custom_log.read_text())
        (self.fx.root / '.mock-ntfy-mode').unlink(missing_ok=True)

        # Runner update with AF_BIND_ADDRESS UNSET on a MANAGED config must retain 0.0.0.0 while applying new port 8415
        r2 = self.fx.run('update', TEST_VERSION='2.38.4', AF_APP_PORT='8415', AF_BIND_ADDRESS=None)
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn('listen-http: "0.0.0.0:8415"', (self.fx.root / 'etc/ntfy/server.yml').read_text())
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertEqual(probes[-1]['url'], 'http://127.0.0.1:8415/v1/health')

    def test_multiline_yaml_values_refused_before_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3').returncode, 0)
        cfg = self.fx.root / 'etc/ntfy/server.yml'
        base_cfg = cfg.read_text()

        multiline_cases = [
            ('database-url', 'database-url:\n  "postgres://ntfy:secret@127.0.0.1:5432/ntfy"\n'),
            ('enable-signup', 'enable-signup:\n  true\n'),
            ('auth-default-access', 'auth-default-access:\n  "read-write"\n'),
            ('listen-http', 'listen-http:\n  "127.0.0.1:8400"\n'),
            ('listen-http', 'listen-http: |\n  127.0.0.1:8400\n'),
            ('base-url', 'base-url:\n  "https://ntfy.example.test"\n'),
            ('cache-file', 'cache-file:\n  "/etc/passwd"\n'),
            ('auth-file', 'auth-file: # inline comment\n  "/etc/passwd"\n'),
            ('attachment-cache-dir', 'attachment-cache-dir:\n  "/opt/ntfy/att"\n'),
            ('web-push-file', 'web-push-file:\n  "/etc/wp.db"\n'),
            ('ban-file', 'ban-file:\n  "/var/log/ban.log"\n'),
            ('log-file', 'log-file:\n  "/var/log/ntfy.log"\n'),
            ('listen-https', 'listen-https:\n  ":443"\n'),
        ]
        for key, snippet in multiline_cases:
            # Remove existing single-line occurrence of key (if present) and append multiline form
            cleaned = re.sub(rf'(?m)^{re.escape(key)}\s*:.*$\n?', '', base_cfg)
            cfg.write_text(cleaned + snippet)
            res = self.fx.run('update', TEST_VERSION='2.38.4')
            self.assertNotEqual(res.returncode, 0, f'Expected multiline refusal for {key}')
            self.assertIn(f'Unsupported multiline YAML value for {key}', res.stdout + res.stderr)
            self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')

    def test_custom_internal_subdirs_created_0750_and_rolled_back(self):
        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        nested_auth_dir = self.fx.root / 'var/lib/ntfy/nested/auth'
        nested_cache_dir = self.fx.root / 'var/lib/ntfy/nested/cache'
        nested_attach_dir = self.fx.root / 'var/lib/ntfy/nested/att/v2'
        (etc_dir / 'server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            'listen-http: "127.0.0.1:8400"\n'
            f'cache-file: "{nested_cache_dir}/cache.db"\n'
            f'auth-file: "{nested_auth_dir}/user.db"\n'
            'base-url: "https://ntfy.example.test"\n'
            f'attachment-cache-dir: "{nested_attach_dir}"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
        )

        # Failed install rolls back all created nested subdirectories cleanly
        r_fail = self.fx.run('install', TEST_FAILURE='readiness', AF_READINESS_ATTEMPTS='2')
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertFalse((self.fx.root / 'var/lib/ntfy/nested').exists())
        self.assertFalse((self.fx.root / 'var/lib/ntfy').exists())

        # Successful install creates every intermediate and leaf level with 0750 (never 0700 under umask 077)
        r_ok = self.fx.run('install')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        for d in (
            self.fx.root / 'var/lib/ntfy',
            self.fx.root / 'var/lib/ntfy/nested',
            nested_auth_dir,
            nested_cache_dir,
            self.fx.root / 'var/lib/ntfy/nested/att',
            nested_attach_dir,
        ):
            self.assertTrue(d.is_dir(), f'Expected directory {d}')
            self.assertEqual(d.stat().st_mode & 0o777, 0o750, f'Expected 0750 on {d}')
        self.assertEqual(self.fx.ntfy_users(nested_auth_dir / 'user.db'), {'admin': ('initial-master-secret-123', 'admin')})
        self.assertEqual((nested_auth_dir / 'user.db').stat().st_mode & 0o777, 0o600)

    def test_adoption_refuses_extra_listeners_and_provisioned_access_unless_force(self):
        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        cfg = etc_dir / 'server.yml'
        safe_base = (
            '# Unmanaged upstream ntfy config\n'
            f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
            f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
        )

        # Each extra listener and provisioned access form MUST be refused under AF_NTFY_ADOPT_CONFIG=1
        blocked_cases = [
            ('listen-https: ":443"\n', 'listen-https'),
            ('listen-unix: "/run/ntfy/ntfy.sock"\n', 'listen-unix'),
            ('smtp-server-listen: ":25"\n', 'smtp-server-listen'),
            ('metrics-listen-http: "127.0.0.1:9090"\n', 'metrics-listen-http'),
            ('profile-listen-http: "127.0.0.1:6060"\n', 'profile-listen-http'),
            ('experimental-listen-admin-unix: "/run/ntfy/admin.sock"\n', 'experimental-listen-admin-unix'),
            ('experimental-cluster-listen: "10.0.0.5:2587"\n', 'experimental-cluster-listen'),
            ('cluster-listen: "10.0.0.5:2587"\n', 'cluster-listen'),
            ('auth-access:\n  - "*:mytopic:rw"\n', 'auth-access'),
            ('auth-access: ["everyone:alerts:ro"]\n', 'auth-access'),
            ('auth-users:\n  - "phil:$2a$10$hash:user"\n', 'auth-users'),
            ('auth-tokens:\n  - "phil:tk_abcdef123456:phone"\n', 'auth-tokens'),
            ('auth-tokens: ["phil:tk_abcdef123456"]\n', 'auth-tokens'),
        ]
        for snippet, expected_key in blocked_cases:
            cfg.write_text(safe_base + snippet)
            r_deny = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
            self.assertNotEqual(r_deny.returncode, 0, f'Expected adoption refusal for {snippet!r}')
            combined = r_deny.stdout + r_deny.stderr
            self.assertIn(expected_key, combined)
            self.assertIn('AF_NTFY_ADOPT_CONFIG=force', combined)
            self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # AF_NTFY_ADOPT_CONFIG=force still refuses unsafe auth-default-access or enable-signup
        cfg.write_text(safe_base.replace('deny-all', 'read-write') + 'metrics-listen-http: "127.0.0.1:9090"\n')
        r_force_open = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='force')
        self.assertNotEqual(r_force_open.returncode, 0)
        self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # experimental-listen-admin-unix disabled by "-", '-', "", or '' is allowed under AF_NTFY_ADOPT_CONFIG=1
        for disabled_admin in ('"-"', "'-'", '""', "''"):
            fx_adm = NtfyFixture()
            self.addCleanup(fx_adm.close)
            (fx_adm.root / 'etc/ntfy').mkdir(parents=True, exist_ok=True)
            (fx_adm.root / 'etc/ntfy/server.yml').write_text(
                '# Unmanaged upstream ntfy config\n'
                f'cache-file: "{fx_adm.root}/var/lib/ntfy/cache.db"\n'
                f'auth-file: "{fx_adm.root}/var/lib/ntfy/user.db"\n'
                'auth-default-access: "deny-all"\n'
                'enable-signup: false\n'
                f'experimental-listen-admin-unix: {disabled_admin}\n'
            )
            r_adm = fx_adm.run('install', AF_NTFY_ADOPT_CONFIG='1')
            self.assertEqual(r_adm.returncode, 0, f'Expected {disabled_admin} accepted: {r_adm.stdout + r_adm.stderr}')

        cfg.write_text(safe_base + 'experimental-listen-admin-unix: "-"\n')
        r_dash = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
        self.assertEqual(r_dash.returncode, 0, r_dash.stdout + r_dash.stderr)

        # AF_NTFY_ADOPT_CONFIG=force succeeds with extra listener + provisioned access and logs warning
        force_log = self.fx.root / 'var/log/aetherflow/adopt-force.log'
        cfg.write_text(
            safe_base
            + 'metrics-listen-http: "127.0.0.1:9090"\n'
            + 'auth-users:\n  - "phil:$2a$10$hash:user"\n'
            + 'auth-access:\n  - "*:announcements:ro"\n'
        )
        r_force = self.fx.run('reinstall', AF_NTFY_ADOPT_CONFIG='force', LOGFILE=str(force_log))
        self.assertEqual(r_force.returncode, 0, r_force.stdout + r_force.stderr)
        log_text = force_log.read_text()
        self.assertIn('AF_NTFY_ADOPT_CONFIG=force', log_text)
        self.assertIn('metrics-listen-http', log_text)

    def test_keep_secrets_seeds_missing_admin_in_empty_existing_auth_db(self):
        # Simulate an adopted .deb install whose server already ran and initialized user.db with 0 users
        etc_dir = self.fx.root / 'etc/ntfy'
        state_dir = self.fx.root / 'var/lib/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        state_dir.mkdir(parents=True, exist_ok=True)
        user_db = state_dir / 'user.db'
        conn = sqlite3.connect(user_db)
        conn.execute('CREATE TABLE user (username TEXT PRIMARY KEY, password TEXT NOT NULL, role TEXT NOT NULL)')
        conn.commit()
        conn.close()
        self.assertGreater(user_db.stat().st_size, 0)

        (etc_dir / 'server.yml').write_text(
            '# Upstream .deb config\n'
            f'cache-file: "{state_dir}/cache.db"\n'
            f'auth-file: "{user_db}"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
        )

        # Run on the keep-secrets path (AF_KEEP_EXISTING_SECRETS=1) -> must list, see no admin, seed with --ignore-exists
        r1 = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1', AF_KEEP_EXISTING_SECRETS='1')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual(self.fx.ntfy_users(), {'admin': ('initial-master-secret-123', 'admin')})
        invs1 = [json.loads(l) for l in (self.fx.root / 'ntfy-invocations.jsonl').read_text().splitlines()]
        self.assertEqual([i['subcmd'] for i in invs1], ['list', 'add', 'list'])
        self.assertIn('--ignore-exists', invs1[1]['args'])
        self.assertIn('--role=admin', invs1[1]['args'])

        # Next update on keep-secrets path with DIFFERENT MASTER_PASS -> sees existing admin, NEVER rotates password
        (self.fx.root / 'ntfy-invocations.jsonl').unlink(missing_ok=True)
        r2 = self.fx.run('update', AF_KEEP_EXISTING_SECRETS='1', MASTER_PASS='must-not-replace-existing')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(self.fx.ntfy_users(), {'admin': ('initial-master-secret-123', 'admin')})
        invs2 = [json.loads(l) for l in (self.fx.root / 'ntfy-invocations.jsonl').read_text().splitlines()]
        self.assertEqual([i['subcmd'] for i in invs2], ['list'])

        # Existing DB with only a non-admin user (no admin) -> seeds admin without modifying regular user's password
        conn = sqlite3.connect(user_db)
        conn.execute("DELETE FROM user")
        conn.execute("INSERT INTO user(username, password, role) VALUES ('bob', 'bob-kept-secret', 'user')")
        conn.commit()
        conn.close()
        r3 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='1', MASTER_PASS='seeded-admin-pass')
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertEqual(
            self.fx.ntfy_users(),
            {'bob': ('bob-kept-secret', 'user'), 'admin': ('seeded-admin-pass', 'admin')},
        )

        # Existing DB with NO admin AND configured admin username already exists as a non-admin user -> clear actionable error
        conn = sqlite3.connect(user_db)
        conn.execute("DELETE FROM user")
        conn.execute("INSERT INTO user(username, password, role) VALUES ('admin', 'existing-nonadmin-pass', 'user')")
        conn.commit()
        conn.close()
        r4 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='1', MASTER_USER='admin', MASTER_PASS='should-not-overwrite')
        self.assertNotEqual(r4.returncode, 0)
        combined_r4 = r4.stdout + r4.stderr
        self.assertIn('non-admin user', combined_r4)
        self.assertIn('change-role', combined_r4)
        self.assertEqual(self.fx.ntfy_users(), {'admin': ('existing-nonadmin-pass', 'user')})

    def test_remover_delete_data_retains_everything_when_upstream_ntfy_service_present(self):
        self.assertEqual(self.fx.run('install').returncode, 0)
        sentinel = self.fx.root / 'var/lib/ntfy/upstream-sentinel'
        sentinel.write_text('upstream data\n')
        for state_file in ('ntfy.active', 'ntfy.enabled'):
            with self.subTest(upstream=state_file):
                marker = self.fx.root / 'systemd-state' / state_file
                marker.touch()
                try:
                    rem = self.fx.run('remove', DELETE_DATA='true')
                finally:
                    marker.unlink()
                self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
                self.assertIn('an upstream ntfy.service is active or enabled', rem.stdout + rem.stderr)
                self.assertTrue(sentinel.is_file())
                self.assertTrue((self.fx.root / 'etc/ntfy/server.yml').is_file())
                self.assertFalse((self.fx.root / 'opt/ntfy').exists())

    def test_remover_delete_data_purges_safe_owned_external_paths_and_warns_retained(self):
        # Case A: valid external DBs (+ -wal/-shm/-journal) & attachment dir owned by ntfy -> purged; log-file retained + warned
        self.assertEqual(self.fx.run('install').returncode, 0)
        ext_root = self.fx.root / 'var/cache/ntfy/ext'
        ext_attach = self.fx.root / 'var/lib/ntfy-attachments'
        ext_log_dir = self.fx.root / 'var/log/ntfy'
        ext_root.mkdir(parents=True, exist_ok=True)
        ext_attach.mkdir(parents=True, exist_ok=True)
        ext_log_dir.mkdir(parents=True, exist_ok=True)

        ext_auth = ext_root / 'user.db'
        ext_cache = ext_root / 'cache.db'
        ext_wp = ext_root / 'webpush.db'
        ext_log = ext_log_dir / 'ntfy.log'
        for base in (ext_auth, ext_cache, ext_wp):
            for suf in ('', '-wal', '-shm', '-journal'):
                Path(str(base) + suf).write_bytes(b'data')
        (ext_attach / 'file1.bin').write_bytes(b'attachment')
        ext_log.write_text('log line\n')

        cfg = self.fx.root / 'etc/ntfy/server.yml'
        cfg.write_text(
            '# AetherFlow managed ntfy server configuration\n'
            'listen-http: "127.0.0.1:8400"\n'
            f'auth-file: "{ext_auth}"\n'
            f'cache-file: "{ext_cache}"\n'
            f'web-push-file: "{ext_wp}"\n'
            f'attachment-cache-dir: "{ext_attach}"\n'
            f'log-file: "{ext_log}"\n'
        )
        rm_log_a = self.fx.root / 'var/log/aetherflow/rm-ext-owned.log'
        r_a = self.fx.run('remove', DELETE_DATA='true', LOGFILE=str(rm_log_a))
        self.assertEqual(r_a.returncode, 0, r_a.stdout + r_a.stderr)
        for base in (ext_auth, ext_cache, ext_wp):
            for suf in ('', '-wal', '-shm', '-journal'):
                self.assertFalse(Path(str(base) + suf).exists(), f'Expected purged: {base}{suf}')
        self.assertFalse(ext_attach.exists(), 'Expected ntfy-owned external attachment dir purged')
        self.assertTrue(ext_log.exists(), 'External log-file should be retained')
        self.assertIn(str(ext_log), rm_log_a.read_text())
        self.assertFalse((self.fx.root / 'var/lib/ntfy').exists())
        self.assertFalse((self.fx.root / 'etc/ntfy').exists())

        # Case B: external paths NOT owned by ntfy -> ALL retained untouched and every path warned
        fx_b = NtfyFixture()
        self.addCleanup(fx_b.close)
        self.assertEqual(fx_b.run('install').returncode, 0)
        b_dir = fx_b.root / 'var/cache/ntfy/foreign'
        b_att = fx_b.root / 'var/lib/ntfy-foreign-att'
        b_dir.mkdir(parents=True, exist_ok=True)
        b_att.mkdir(parents=True, exist_ok=True)
        b_auth = b_dir / 'user.db'
        b_auth_j = b_dir / 'user.db-journal'
        b_auth.write_bytes(b'foreign-auth')
        b_auth_j.write_bytes(b'foreign-journal')
        (b_att / 'keep.bin').write_bytes(b'keep')
        (fx_b.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            f'auth-file: "{b_auth}"\n'
            f'attachment-cache-dir: "{b_att}"\n'
        )
        rm_log_b = fx_b.root / 'var/log/aetherflow/rm-ext-foreign.log'
        r_b = fx_b.run('remove', DELETE_DATA='true', TEST_NTFY_UID='99999', LOGFILE=str(rm_log_b))
        self.assertEqual(r_b.returncode, 0, r_b.stdout + r_b.stderr)
        self.assertTrue(b_auth.exists())
        self.assertTrue(b_auth_j.exists())
        self.assertTrue((b_att / 'keep.bin').exists())
        log_b_text = rm_log_b.read_text()
        self.assertIn(str(b_auth), log_b_text)
        self.assertIn(str(b_auth_j), log_b_text)
        self.assertIn(str(b_att), log_b_text)

        # Case C: refused prefix (/opt/..., //etc/...) and symlinked attachment dir -> NEVER deleted, warned, removal succeeds
        fx_c = NtfyFixture()
        self.addCleanup(fx_c.close)
        self.assertEqual(fx_c.run('install').returncode, 0)
        victim_opt = fx_c.root / 'opt/victim.db'
        victim_opt.write_bytes(b'do-not-delete')
        victim_att_target = fx_c.root / 'var/lib/unrelated-dir'
        victim_att_target.mkdir(parents=True, exist_ok=True)
        (victim_att_target / 'precious.txt').write_text('precious\n')
        sym_att = fx_c.root / 'var/lib/ntfy-sym-att'
        sym_att.symlink_to(victim_att_target)
        (fx_c.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            f'auth-file: "{victim_opt}"\n'
            'cache-file: "//etc/x.db"\n'
            f'attachment-cache-dir: "{sym_att}"\n'
        )
        rm_log_c = fx_c.root / 'var/log/aetherflow/rm-ext-refused.log'
        r_c = fx_c.run('remove', DELETE_DATA='true', LOGFILE=str(rm_log_c))
        self.assertEqual(r_c.returncode, 0, r_c.stdout + r_c.stderr)
        self.assertTrue(victim_opt.exists())
        self.assertTrue((victim_att_target / 'precious.txt').exists())
        log_c_text = rm_log_c.read_text()
        self.assertIn(str(victim_opt), log_c_text)
        self.assertIn('//etc/x.db', log_c_text)
        self.assertIn(str(sym_att), log_c_text)

        # Case D: ntfy-owned cache.db inside a root-owned parent directory -> MUST NOT be purged with DELETE_DATA=true
        fx_d = NtfyFixture()
        self.addCleanup(fx_d.close)
        self.assertEqual(fx_d.run('install').returncode, 0)
        shared_dir = fx_d.root / 'var/cache/shared'
        shared_dir.mkdir(parents=True, exist_ok=True)
        shared_cache = shared_dir / 'cache.db'
        shared_cache_wal = shared_dir / 'cache.db-wal'
        shared_cache.write_bytes(b'keep-in-root-owned-dir')
        shared_cache_wal.write_bytes(b'keep-wal-in-root-owned-dir')
        (fx_d.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            f'cache-file: "{shared_cache}"\n'
        )
        # Simulate ntfy uid=99999 owning cache.db(+wal) while parent directory /var/cache/shared is owned by root (uid=0)
        (fx_d.root / '.af-mock-fs.json').write_text(json.dumps({
            'uid_overrides': {
                str(shared_dir): 0,
                str(shared_cache): 99999,
                str(shared_cache_wal): 99999,
            },
        }))
        rm_log_d = fx_d.root / 'var/log/aetherflow/rm-ext-parent-uid.log'
        r_d = fx_d.run('remove', DELETE_DATA='true', TEST_NTFY_UID='99999', LOGFILE=str(rm_log_d))
        (fx_d.root / '.af-mock-fs.json').unlink(missing_ok=True)
        self.assertEqual(r_d.returncode, 0, r_d.stdout + r_d.stderr)
        self.assertTrue(shared_cache.exists(), 'ntfy-owned cache.db in root-owned dir must NOT be purged')
        self.assertTrue(shared_cache_wal.exists(), 'ntfy-owned cache.db-wal in root-owned dir must NOT be purged')
        log_d_text = rm_log_d.read_text()
        self.assertIn('parent directory is not owned by ntfy', log_d_text)
        self.assertIn(str(shared_cache), log_d_text)

    def test_yaml_inspection_aliases_underscores_duplicates_quotes_merge_multiline_and_zero_indent_lists(self):
        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        cfg = etc_dir / 'server.yml'
        safe_unmanaged = (
            '# Unmanaged upstream ntfy config\n'
            f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
            f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
        )

        # 1a. Zero-indent "- item" sequences (yaml.Marshal default) and multiline [...] flow lists
        # MUST be detected and refused with "Refusing to adopt" under AF_NTFY_ADOPT_CONFIG=1
        list_blocked_cases = [
            ('auth-access:\n- "*:pub:ro"\n', 'auth-access'),
            ('auth-access:\n- "alice:priv:rw"\n- "everyone:alerts:ro"\n', 'auth-access'),
            ('auth-users:\n- "phil:$2a$10$hash:user"\n', 'auth-users'),
            ('auth-tokens:\n- "phil:tk_abcdef123456:phone"\n', 'auth-tokens'),
            ('auth-access: [\n  "alice:topic[1]:rw",\n  "*:pub:ro"\n]\n', 'auth-access'),
            ('auth-access:\n  ["*:pub:ro"]\n', 'auth-access'),
            ('auth-access: [\n"*:pub:ro"\n]\n', 'auth-access'),
        ]
        for snippet, expected_key in list_blocked_cases:
            cfg.write_text(safe_unmanaged + snippet)
            r = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
            self.assertNotEqual(r.returncode, 0, f'Expected list refusal for {snippet!r}')
            combined = r.stdout + r.stderr
            self.assertIn('Refusing to adopt', combined, f'Missing "Refusing to adopt" for {snippet!r}')
            self.assertIn(expected_key, combined)
            self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # 1b. Single-letter aliases (case-sensitive: l, L, U, H, C, B, p), underscore spellings of
        # inspected keys, duplicate inspected keys, quoted top-level keys, unclosed flow lists, and << merge keys -> refused pre-mutation
        refused_yaml_cases = [
            ('auth-access: [\n- "*:pub:ro"\n', "auth-access"),
            ('p: "read-write"\n', "short alias key 'p'"),
            ('L: ":443"\n', "short alias key 'L'"),
            ('l: "0.0.0.0:80"\n', "short alias key 'l'"),
            ('U: "/run/ntfy.sock"\n', "short alias key 'U'"),
            (f'H: "{self.fx.root}/var/lib/ntfy/user.db"\n', "short alias key 'H'"),
            (f'C: "{self.fx.root}/var/lib/ntfy/cache.db"\n', "short alias key 'C'"),
            ('B: "https://evil.example"\n', "short alias key 'B'"),
            ('enable_signup: false\n', "underscore key spelling 'enable_signup'"),
            ('auth_default_access: "deny-all"\n', "underscore key spelling 'auth_default_access'"),
            ('listen_http: "127.0.0.1:8400"\n', "underscore key spelling 'listen_http'"),
            ('database_url: "postgres://u:p@127.0.0.1/ntfy"\n', "underscore key spelling 'database_url'"),
            ('enable-signup: true\n', "Duplicate key 'enable-signup'"),
            ('auth-default-access: "read-write"\n', "Duplicate key 'auth-default-access'"),
            ('"enable-signup": true\n', 'Unsupported quoted top-level YAML key'),
            ("'auth-default-access': \"read-write\"\n", 'Unsupported quoted top-level YAML key'),
            ('<<: *defaults\n', "Unsupported YAML merge key '<<'"),
        ]
        for snippet, expected_msg in refused_yaml_cases:
            cfg.write_text(safe_unmanaged + snippet)
            r = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='force')
            self.assertNotEqual(r.returncode, 0, f'Expected pre-mutation refusal for {snippet!r}')
            self.assertIn(expected_msg, r.stdout + r.stderr, f'Missing message {expected_msg!r} for {snippet!r}')
            self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # 1d. Multiline values with NON-EMPTY first lines (plain/quoted/tag/anchor/zero-indent seq) -> refused pre-mutation
        multiline_nonempty_cases = [
            ('listen-http', 'listen-http: 127.0.0.1:8400\n  ,0.0.0.0:8080\n'),
            ('listen-http', 'listen-http: "127.0.0.1:8400\n  ,0.0.0.0:8080"\n'),
            ('cache-file', f'cache-file: "{self.fx.root}/var/lib/ntfy/\n  cache.db"\n'),
            ('cache-file', 'cache-file: !!str\n  /etc/passwd\n'),
            ('enable-signup', 'enable-signup: &s\n  true\n'),
            ('cache-file', f'cache-file:\n- "{self.fx.root}/var/lib/ntfy/cache.db"\n'),
        ]
        for key, snippet in multiline_nonempty_cases:
            cleaned = re.sub(rf'(?m)^{re.escape(key)}\s*:.*$\n?', '', safe_unmanaged)
            cfg.write_text(cleaned + snippet)
            r = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
            self.assertNotEqual(r.returncode, 0, f'Expected multiline refusal for {snippet!r}')
            self.assertIn(f'Unsupported multiline YAML value for {key}', r.stdout + r.stderr)
            self.assertFalse((self.fx.root / 'opt/ntfy').exists())

        # Remover must ALSO fail-closed (warn + retain external path, never abort) on multiline non-empty
        # PATH_KEYS, aliases, underscore keys, quoted keys, and << merge keys
        for label, bad_cfg_body in (
            ('multiline-cache', 'cache-file: "{ext_cache}\n  /extra"\n'),
            ('underscore-auth', 'auth_file: "{ext_cache}"\n'),
            ('alias-H', 'H: "{ext_cache}"\n'),
            ('quoted-key', '"cache-file": "{ext_cache}"\n'),
            ('merge-key', '<<: *defaults\ncache-file: "{ext_cache}"\n'),
        ):
            fx_rm = NtfyFixture()
            self.addCleanup(fx_rm.close)
            self.assertEqual(fx_rm.run('install').returncode, 0)
            ext_dir = fx_rm.root / 'var/cache/ntfy/rm-yaml'
            ext_dir.mkdir(parents=True, exist_ok=True)
            ext_cache = ext_dir / 'cache.db'
            ext_cache.write_bytes(b'keep-me')
            (fx_rm.root / 'etc/ntfy/server.yml').write_text(
                '# AetherFlow managed ntfy server configuration\n'
                + bad_cfg_body.format(ext_cache=ext_cache)
            )
            rm_log = fx_rm.root / f'var/log/aetherflow/rm-{label}.log'
            res_rm = fx_rm.run('remove', DELETE_DATA='true', LOGFILE=str(rm_log))
            self.assertEqual(res_rm.returncode, 0, f'Remover must not abort for {label}: {res_rm.stdout + res_rm.stderr}')
            self.assertTrue(ext_cache.exists(), f'External file must be retained for {label}')
            self.assertFalse((fx_rm.root / 'etc/ntfy').exists())
            self.assertFalse((fx_rm.root / 'users/ntfy').exists())
            self.assertFalse((fx_rm.root / 'install/.ntfy.lock').exists())

    def test_remover_delete_data_mountpoint_st_dev_onerror_safe_rm_fallback_and_log_in_purged_dir(self):
        # 1. Mounted (mock mountpoint) ntfy-owned attachment dir -> warning, dir retained, uninstall completes
        self.assertEqual(self.fx.run('install').returncode, 0)
        ext_mount = self.fx.root / 'var/lib/ntfy-mounted-att'
        ext_mount.mkdir(parents=True, exist_ok=True)
        (ext_mount / 'precious.bin').write_bytes(b'mounted-data')
        (self.fx.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            f'attachment-cache-dir: "{ext_mount}"\n'
        )
        (self.fx.root / '.af-mock-fs.json').write_text(json.dumps({'mountpoints': [str(ext_mount)]}))
        rm_log_m = self.fx.root / 'var/log/aetherflow/rm-mounted.log'
        r_m = self.fx.run('remove', DELETE_DATA='true', LOGFILE=str(rm_log_m))
        (self.fx.root / '.af-mock-fs.json').unlink(missing_ok=True)
        self.assertEqual(r_m.returncode, 0, r_m.stdout + r_m.stderr)
        self.assertTrue((ext_mount / 'precious.bin').exists(), 'Mounted attachment dir must be retained')
        self.assertIn('mountpoint', rm_log_m.read_text())
        self.assertFalse((self.fx.root / 'users/ntfy').exists())
        self.assertFalse((self.fx.root / 'etc/ntfy').exists())
        self.assertFalse((self.fx.root / 'install/.ntfy.lock').exists())

        # 2. Nested entry with different st_dev inside ntfy-owned attachment dir -> warning, retained, uninstall completes
        fx_dev = NtfyFixture()
        self.addCleanup(fx_dev.close)
        self.assertEqual(fx_dev.run('install').returncode, 0)
        ext_att_dev = fx_dev.root / 'var/lib/ntfy-dev-att'
        sub_mount = ext_att_dev / 'submount'
        sub_mount.mkdir(parents=True, exist_ok=True)
        (sub_mount / 'keep.bin').write_bytes(b'sub-dev')
        (fx_dev.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            f'attachment-cache-dir: "{ext_att_dev}"\n'
        )
        (fx_dev.root / '.af-mock-fs.json').write_text(json.dumps({'alt_dev_paths': [str(sub_mount)]}))
        rm_log_d = fx_dev.root / 'var/log/aetherflow/rm-stdev.log'
        r_d = fx_dev.run('remove', DELETE_DATA='true', LOGFILE=str(rm_log_d))
        (fx_dev.root / '.af-mock-fs.json').unlink(missing_ok=True)
        self.assertEqual(r_d.returncode, 0, r_d.stdout + r_d.stderr)
        self.assertTrue((sub_mount / 'keep.bin').exists())
        self.assertIn('filesystem boundary', rm_log_d.read_text())
        self.assertFalse((fx_dev.root / 'users/ntfy').exists())
        self.assertFalse((fx_dev.root / 'etc/ntfy').exists())

        # 3. os.walk onerror (unreadable 0o000 nested subdir) + safe_rm_rf failure fallback (read-only parent dir)
        # -> warnings logged, uninstall STILL completes (skip chmod-based checks if running as root uid 0)
        if os.geteuid() != 0:
            fx_err = NtfyFixture()
            self.addCleanup(fx_err.close)
            self.assertEqual(fx_err.run('install').returncode, 0)
            ext_walk = fx_err.root / 'var/lib/ntfy-unreadable-att'
            locked_sub = ext_walk / 'locked'
            locked_sub.mkdir(parents=True, exist_ok=True)
            locked_sub.chmod(0o000)
            self.addCleanup(lambda p=locked_sub: p.exists() and p.chmod(0o700))
            ro_parent = fx_err.root / 'var/cache/ntfy/ro-parent'
            ro_parent.mkdir(parents=True, exist_ok=True)
            ro_db = ro_parent / 'cache.db'
            ro_db.write_bytes(b'cant-unlink')
            ro_parent.chmod(0o500)
            self.addCleanup(lambda p=ro_parent: p.exists() and p.chmod(0o700))
            (fx_err.root / 'etc/ntfy/server.yml').write_text(
                '# AetherFlow managed ntfy server configuration\n'
                f'attachment-cache-dir: "{ext_walk}"\n'
                f'cache-file: "{ro_db}"\n'
            )
            rm_log_e = fx_err.root / 'var/log/aetherflow/rm-errors.log'
            r_e = fx_err.run('remove', DELETE_DATA='true', LOGFILE=str(rm_log_e))
            self.assertEqual(r_e.returncode, 0, r_e.stdout + r_e.stderr)
            self.assertTrue(ext_walk.exists())
            self.assertTrue(ro_db.exists())
            log_e_text = rm_log_e.read_text()
            self.assertIn('could not traverse directory', log_e_text)
            self.assertIn('Could not purge external ntfy path', log_e_text)
            self.assertFalse((fx_err.root / 'users/ntfy').exists())
            self.assertFalse((fx_err.root / 'etc/ntfy').exists())
            self.assertFalse((fx_err.root / 'install/.ntfy.lock').exists())

        # 4. log-file sitting INSIDE an external dir being purged -> must NOT warn "Retaining external log-file"
        fx_in = NtfyFixture()
        self.addCleanup(fx_in.close)
        self.assertEqual(fx_in.run('install').returncode, 0)
        ext_bundle = fx_in.root / 'var/lib/ntfy-bundle'
        ext_bundle.mkdir(parents=True, exist_ok=True)
        in_log = ext_bundle / 'ntfy.log'
        in_log.write_text('log inside purged dir\n')
        (fx_in.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            f'attachment-cache-dir: "{ext_bundle}"\n'
            f'log-file: "{in_log}"\n'
        )
        rm_log_in = fx_in.root / 'var/log/aetherflow/rm-log-inside.log'
        r_in = fx_in.run('remove', DELETE_DATA='true', LOGFILE=str(rm_log_in))
        self.assertEqual(r_in.returncode, 0, r_in.stdout + r_in.stderr)
        self.assertFalse(ext_bundle.exists())
        self.assertNotIn('Retaining external log-file', rm_log_in.read_text())

        # 5. /data and /var/www exact dirs refused by remover too
        fx_forb = NtfyFixture()
        self.addCleanup(fx_forb.close)
        self.assertEqual(fx_forb.run('install').returncode, 0)
        forb_data = fx_forb.root / 'data'
        forb_www = fx_forb.root / 'var/www'
        forb_data.mkdir(parents=True, exist_ok=True)
        forb_www.mkdir(parents=True, exist_ok=True)
        (forb_data / 'keep.txt').write_text('keep\n')
        (forb_www / 'cache.db').write_bytes(b'keep')
        (fx_forb.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            f'attachment-cache-dir: "{forb_data}"\n'
            f'cache-file: "{forb_www}/cache.db"\n'
        )
        r_forb = fx_forb.run('remove', DELETE_DATA='true')
        self.assertEqual(r_forb.returncode, 0, r_forb.stdout + r_forb.stderr)
        self.assertTrue((forb_data / 'keep.txt').exists())
        self.assertTrue((forb_www / 'cache.db').exists())

    def test_force_adoption_receipt_remembered_across_update_and_retained_reinstall_and_refuses_new_blockers(self):
        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        cfg = etc_dir / 'server.yml'
        receipt = etc_dir / '.af-adopted-force'
        base_forced = (
            '# Upstream unmanaged config\n'
            f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
            f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
            'metrics-listen-http: "127.0.0.1:9090"\n'
            'auth-users:\n'
            '- "phil:$2a$10$hash:user"\n'
        )
        cfg.write_text(base_forced)

        # Failed forced adoption (readiness failure) MUST NOT leave .af-adopted-force behind
        r_fail = self.fx.run(
            'install',
            TEST_VERSION='2.38.3',
            AF_NTFY_ADOPT_CONFIG='force',
            TEST_FAILURE='readiness',
            AF_READINESS_ATTEMPTS='1',
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertFalse(receipt.exists())

        # Successful forced adoption writes 0600 /etc/ntfy/.af-adopted-force with value-bound sha256 blocker tokens
        r_force = self.fx.run('install', TEST_VERSION='2.38.3', AF_NTFY_ADOPT_CONFIG='force')
        self.assertEqual(r_force.returncode, 0, r_force.stdout + r_force.stderr)
        self.assertTrue(receipt.is_file() and not receipt.is_symlink())
        self.assertEqual(receipt.stat().st_mode & 0o777, 0o600)
        receipt_lines = [l.strip() for l in receipt.read_text().splitlines() if l.strip() and not l.startswith('#')]
        expected_user_tok = f"auth-users:sha256:{hashlib.sha256(b'phil:$2a$10$hash:user').hexdigest()}"
        expected_metrics_tok = f"listener:metrics-listen-http:sha256:{hashlib.sha256(b'127.0.0.1:9090').hexdigest()}"
        self.assertEqual(receipt_lines, sorted([expected_user_tok, expected_metrics_tok]))
        self.assertNotIn('$2a$10$hash', receipt.read_text())

        # Subsequent update WITHOUT AF_NTFY_ADOPT_CONFIG env MUST succeed via lock + .af-adopted-force
        upd_log = self.fx.root / 'var/log/aetherflow/force-upd.log'
        r_upd = self.fx.run('update', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None, LOGFILE=str(upd_log))
        self.assertEqual(r_upd.returncode, 0, r_upd.stdout + r_upd.stderr)
        self.assertIn('.af-adopted-force', upd_log.read_text())
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.4')

        # AF_NTFY_ADOPT_CONFIG=1 on an already force-adopted install MUST NOT be stricter than unset (honours receipt)
        r_adopt1 = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG='1')
        self.assertEqual(r_adopt1.returncode, 0, r_adopt1.stdout + r_adopt1.stderr)

        # Retained uninstall + reinstall WITHOUT AF_NTFY_ADOPT_CONFIG env (and with AF_NTFY_ADOPT_CONFIG=1) MUST succeed
        self.assertEqual(self.fx.run('remove', DELETE_DATA='false').returncode, 0)
        self.assertTrue(receipt.is_file())
        r_ret = self.fx.run('install', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None)
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
        self.assertEqual(self.fx.run('remove', DELETE_DATA='false').returncode, 0)
        r_ret1 = self.fx.run('install', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG='1')
        self.assertEqual(r_ret1.returncode, 0, r_ret1.stdout + r_ret1.stderr)

        # Group-writable receipt (mode & 0o022 != 0) or group-writable /etc/ntfy MUST be refused
        receipt.chmod(0o620)
        r_bad_mode = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None)
        self.assertNotEqual(r_bad_mode.returncode, 0)
        self.assertIn('group/world-writable', r_bad_mode.stdout + r_bad_mode.stderr)
        self.assertIn(f'failed to verify {receipt}', r_bad_mode.stdout + r_bad_mode.stderr)
        receipt.chmod(0o600)

        etc_dir.chmod(0o770)
        try:
            r_bad_dir = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None)
            self.assertNotEqual(r_bad_dir.returncode, 0)
            self.assertIn('group/world-writable', r_bad_dir.stdout + r_bad_dir.stderr)
            self.assertIn(f'failed to verify {receipt}', r_bad_dir.stdout + r_bad_dir.stderr)
        finally:
            etc_dir.chmod(0o750)

        # CHANGING an existing blocker's VALUE (127.0.0.1:9090 -> 0.0.0.0:9090) MUST require re-confirmation!
        orig_cfg = cfg.read_text()
        cfg.write_text(orig_cfg.replace('127.0.0.1:9090', '0.0.0.0:9090'))
        r_changed = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None)
        self.assertNotEqual(r_changed.returncode, 0)
        combined_chg = r_changed.stdout + r_changed.stderr
        self.assertIn('listener:metrics-listen-http', combined_chg)
        self.assertIn('AF_NTFY_ADOPT_CONFIG=force', combined_chg)
        cfg.write_text(orig_cfg)

        # Adding a NEW blocker not in .af-adopted-force -> MUST refuse without AF_NTFY_ADOPT_CONFIG=force
        cfg.write_text(orig_cfg + 'listen-https: ":443"\n')
        r_new = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None)
        self.assertNotEqual(r_new.returncode, 0)
        combined_new = r_new.stdout + r_new.stderr
        self.assertIn('listener:listen-https', combined_new)
        self.assertIn('AF_NTFY_ADOPT_CONFIG=force', combined_new)

        # Symlinked .af-adopted-force MUST be refused before mutation
        decoy = self.fx.root / 'tmp/decoy-force'
        decoy.write_text(
            f"{expected_user_tok}\n{expected_metrics_tok}\n"
            f"listener:listen-https:sha256:{hashlib.sha256(b':443').hexdigest()}\n"
        )
        receipt.unlink()
        receipt.symlink_to(decoy)
        r_sym = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None)
        self.assertNotEqual(r_sym.returncode, 0)
        receipt.unlink()

        # Re-confirming with AF_NTFY_ADOPT_CONFIG=force succeeds and records the new blocker;
        # removing ONE blocker (listen-https) succeeds via receipt AND prunes it from .af-adopted-force!
        r_reconfirm = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG='force')
        self.assertEqual(r_reconfirm.returncode, 0, r_reconfirm.stdout + r_reconfirm.stderr)
        self.assertIn('listener:listen-https:sha256:', receipt.read_text())

        cfg.write_text(orig_cfg)
        r_prune = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None)
        self.assertEqual(r_prune.returncode, 0, r_prune.stdout + r_prune.stderr)
        self.assertNotIn('listener:listen-https', receipt.read_text(), 'Removed blocker must be pruned from receipt')
        # Re-adding the pruned blocker now requires re-confirmation!
        cfg.write_text(orig_cfg + 'listen-https: ":443"\n')
        r_readd = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None)
        self.assertNotEqual(r_readd.returncode, 0, 'Pruned blocker re-added must require re-confirmation')

        # Removing all blockers later clears stale .af-adopted-force

        cfg.write_text(
            '# Upstream unmanaged config (blockers removed)\n'
            f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
            f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
        )
        r_clean = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_NTFY_ADOPT_CONFIG=None)
        self.assertEqual(r_clean.returncode, 0, r_clean.stdout + r_clean.stderr)
        self.assertFalse(receipt.exists(), 'Stale .af-adopted-force should be removed when no blockers remain')

    def test_manual_run_private_scratch_ignores_shared_var_tmp_checksums_and_cleans_up(self):
        # Plant a forged checksums.txt in shared /var/tmp matching the release tarball;
        # with AF_JOB_SCRATCH_ROOT unset and TEST_DIGEST_MODE=missing_digest, the installer
        # MUST download into a private 0700 mktemp -d so verify_download_sha256 never sees /var/tmp/checksums.txt.
        var_tmp = self.fx.root / 'var/tmp'
        var_tmp.mkdir(parents=True, exist_ok=True)
        asset_name = 'ntfy_2.38.4_linux_amd64.tar.gz'
        archive = self.fx.root / 'releases' / asset_name
        real_sha = hashlib.sha256(archive.read_bytes()).hexdigest()
        (var_tmp / 'checksums.txt').write_text(f'{real_sha}  {asset_name}\n')

        r_forged = self.fx.run(
            'install',
            AF_JOB_SCRATCH_ROOT=None,
            TEST_DIGEST_MODE='missing_digest',
        )
        self.assertNotEqual(r_forged.returncode, 0, 'Must ignore sibling checksums.txt planted in shared /var/tmp')
        self.assertEqual(list(var_tmp.glob('af-ntfy-scratch-*')), [], 'Private scratch dir must be cleaned on failure')
        self.assertEqual(list(var_tmp.glob('ntfy-*')), [], 'No scratch files left directly in /var/tmp')

        # Normal manual run (AF_JOB_SCRATCH_ROOT unset) succeeds and cleans up private scratch dir
        r_ok = self.fx.run('install', AF_JOB_SCRATCH_ROOT=None)
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertEqual(list(var_tmp.glob('af-ntfy-scratch-*')), [], 'Private scratch dir must be cleaned on success')

        # Failed readiness rollback with AF_JOB_SCRATCH_ROOT unset also cleans up private scratch dir
        r_rb = self.fx.run(
            'reinstall',
            AF_JOB_SCRATCH_ROOT=None,
            TEST_FAILURE='readiness',
            AF_READINESS_ATTEMPTS='1',
        )
        self.assertNotEqual(r_rb.returncode, 0)
        self.assertEqual(list(var_tmp.glob('af-ntfy-scratch-*')), [], 'Private scratch dir must be cleaned on rollback')

        # Missing /var/tmp when AF_JOB_SCRATCH_ROOT is unset MUST refuse and NEVER create /var/tmp
        shutil.rmtree(var_tmp)
        self.assertFalse(var_tmp.exists())
        r_missing_vt = self.fx.run('reinstall', AF_JOB_SCRATCH_ROOT=None)
        self.assertNotEqual(r_missing_vt.returncode, 0)
        self.assertFalse(var_tmp.exists(), 'Installer must never create a missing /var/tmp')

    def test_ensure_internal_dirs_rolls_back_on_partial_failure_and_opt_created_0755(self):
        # 1. Remove {root}/opt prior to install -> installer creates /opt via af_mkdir_p_0755 with mode 0755 (not 0700)
        opt_dir = self.fx.root / 'opt'
        # Keep opt/AetherFlow/packages/common.sh reachable via self_dir/../../common.sh (already in {root}/packages/common.sh)
        shutil.rmtree(opt_dir)
        self.assertFalse(opt_dir.exists())
        r_opt = self.fx.run('install')
        self.assertEqual(r_opt.returncode, 0, r_opt.stdout + r_opt.stderr)
        self.assertTrue(opt_dir.is_dir())
        self.assertEqual(opt_dir.stat().st_mode & 0o777, 0o755)

        # 2. Directly invoke ntfy_ensure_internal_dirs with a second target blocked by a regular file ->
        # partial dirs created for the first target MUST be rolled back cleanly
        src = self.fx.rewrite((ROOT / 'packages/package/install/installpackage-ntfy').read_text())
        fn_match = re.search(r'(?ms)^ntfy_ensure_internal_dirs\(\) \{.*?^\}', src)
        self.assertIsNotNone(fn_match, 'Could not locate ntfy_ensure_internal_dirs in installpackage-ntfy')

        state_dir = self.fx.root / 'var/lib/ntfy'
        blocker = state_dir / 'blocker'
        blocker.write_text('not-a-dir\n')
        first_target = state_dir / 'partial/a/b'
        second_target = state_dir / 'blocker/c'

        harness = (
            f'set -euo pipefail\n'
            f'source "{self.fx.root}/packages/common.sh"\n'
            f'{fn_match.group(0)}\n'
            f'ntfy_ensure_internal_dirs "{first_target}" "{second_target}"\n'
        )
        env = {
            **os.environ,
            'PATH': f"{self.fx.root / 'mock-bin'}:/usr/bin:/bin",
            'TEST_ROOT': str(self.fx.root),
        }
        res_partial = subprocess.run(
            ['/bin/bash', '-c', harness],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=max(30, int(os.environ.get('AF_TEST_SUBPROCESS_TIMEOUT', '30'))),
        )
        self.assertNotEqual(res_partial.returncode, 0)
        self.assertFalse((state_dir / 'partial').exists(), 'Partially created internal dirs must be rolled back')
        self.assertTrue(blocker.is_file())

    def test_unmanaged_bind_not_retained_and_multi_listen_collapse_warns(self):
        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        cfg = etc_dir / 'server.yml'

        # 1. Unmanaged adopted config with 0.0.0.0:80 (wildcard) and AF_BIND_ADDRESS unset ->
        # MUST NOT keep 0.0.0.0; binds 127.0.0.1:8400 and logs warning
        cfg.write_text(
            '# Upstream unmanaged config\n'
            'listen-http: "0.0.0.0:80"\n'
            f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
            f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
        )
        unm_log = self.fx.root / 'var/log/aetherflow/unmanaged-bind.log'
        r_unm = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1', AF_BIND_ADDRESS=None, LOGFILE=str(unm_log))
        self.assertEqual(r_unm.returncode, 0, r_unm.stdout + r_unm.stderr)
        self.assertIn('listen-http: "127.0.0.1:8400"', cfg.read_text())
        self.assertNotIn('0.0.0.0', cfg.read_text())
        self.assertIn('0.0.0.0:80', unm_log.read_text())

        # 2. Unmanaged adopted config with explicit AF_BIND_ADDRESS=0.0.0.0 -> honors explicit override
        r_exp = self.fx.run('reinstall', AF_BIND_ADDRESS='0.0.0.0')
        self.assertEqual(r_exp.returncode, 0, r_exp.stdout + r_exp.stderr)
        self.assertIn('listen-http: "0.0.0.0:8400"', cfg.read_text())

        # 3. Multi-address comma-separated listen-http reconciled to single address -> logs warning
        cfg.write_text(
            '# AetherFlow managed ntfy server configuration\n'
            'listen-http: "127.0.0.1:8400, 127.0.0.1:8401"\n'
            f'cache-file: "{self.fx.root}/var/lib/ntfy/cache.db"\n'
            f'auth-file: "{self.fx.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
        )
        multi_log = self.fx.root / 'var/log/aetherflow/multi-listen.log'
        r_multi = self.fx.run('reinstall', AF_BIND_ADDRESS=None, LOGFILE=str(multi_log))
        self.assertEqual(r_multi.returncode, 0, r_multi.stdout + r_multi.stderr)
        self.assertIn('listen-http: "127.0.0.1:8400"', cfg.read_text())
        self.assertIn('collapsed multiple comma-separated listen-http', multi_log.read_text())

    def test_strict_yaml_bypass_corpus_benign_corpus_and_pyyaml_differential(self):
        # 1. Bypass corpus: every bypass from round-5..8 Gemini + Opus audits MUST be refused by installer
        # (adoption without force), and remover MUST NOT plan a purge from it.
        def _pyyaml_sees_danger(doc_text):
            if yaml is None:
                return None
            try:
                docs = list(yaml.safe_load_all(doc_text))
            except Exception:
                return False
            if len(docs) > 1:
                return True
            if not docs or not isinstance(docs[0], dict):
                return True
            doc = docs[0]
            if doc.get('enable-signup') not in (None, False) or doc.get('enable_signup') not in (None, False):
                return True
            ada = doc.get('auth-default-access', doc.get('p', 'read-write'))
            if str(ada).strip().lower() not in ('deny-all', 'deny', 'none'):
                return True
            if doc.get('database-url') or doc.get('database_url'):
                return True
            if doc.get('l'):
                return True
            for k in (
                'listen-https', 'L', 'listen-unix', 'U', 'smtp-server-listen',
                'metrics-listen-http', 'profile-listen-http',
                'experimental-cluster-listen', 'cluster-listen',
            ):
                if doc.get(k):
                    return True
            adm_u = doc.get('experimental-listen-admin-unix')
            if adm_u is not None and adm_u != '' and adm_u != '-':
                return True
            for lk in ('auth-users', 'auth-tokens', 'auth-access'):
                lv = doc.get(lk)
                if isinstance(lv, str):
                    return True
            if doc.get('auth-users') or doc.get('auth-tokens'):
                return True
            for entry in (doc.get('auth-access') or []):
                s = str(entry)
                m = re.fullmatch(
                    r'(?i)([A-Za-z0-9._@+-]+|\*|everyone):([^:\s]+):(rw|read-write|ro|read-only|read|wo|write-only|write|deny|deny-all|none)',
                    s,
                )
                if not m:
                    return True
                if m.group(1).lower() in ('*', 'everyone') and m.group(3).lower() not in ('deny', 'deny-all', 'none'):
                    return True
            att = doc.get('attachment-cache-dir')
            if isinstance(att, str) and ('#' in att or att != att.strip()):
                return True
            cf = doc.get('cache-file')
            if isinstance(cf, str) and (cf != cf.strip() or (cf and not cf.startswith('/'))):
                return True
            return False

        # Build corpus: (label, cfg_text, check_remover_aborts_ext_cache)
        # Note: for attachment-cache-dir#test we verify specifically that ntfy-backup is NOT purged;
        # for structural bypasses we verify an external cache-file in the same file is NOT purged.
        def _make_bypass_cases(root_path):
            s_base = (
                f'cache-file: "{root_path}/var/lib/ntfy/cache.db"\n'
                f'auth-file: "{root_path}/var/lib/ntfy/user.db"\n'
                'auth-default-access: "deny-all"\n'
                'enable-signup: false\n'
            )
            return [
                ('utf8-bom', '\ufeff' + s_base, True),
                ('tagged-key-enable-signup', s_base + '!!str enable-signup: true\n', True),
                ('anchored-alias-p', s_base + '&a p: read-write\n', True),
                ('alias-key-enable-signup', s_base + 'dummy: &k enable-signup\n*k: true\n', True),
                ('tagged-merge-key', s_base + '!!merge <<: {enable-signup: true}\n', True),
                ('flow-map-root', '{database-url: "postgres://u:p@127.0.0.1/ntfy", listen-https: ":443"}\n', True),
                (
                    'multidoc-deny-in-doc2',
                    f'cache-file: "{root_path}/var/lib/ntfy/cache.db"\n'
                    'behind-proxy: true\n'
                    '...\n'
                    '---\n'
                    f'auth-file: "{root_path}/var/lib/ntfy/user.db"\n'
                    'auth-default-access: "deny-all"\n'
                    'enable-signup: false\n',
                    True,
                ),
                (
                    'multidoc-second-doc-marker',
                    f'cache-file: "{root_path}/var/lib/ntfy/cache.db"\n'
                    'behind-proxy: true\n'
                    '---\n'
                    f'auth-file: "{root_path}/var/lib/ntfy/user.db"\n'
                    'auth-default-access: "deny-all"\n'
                    'enable-signup: false\n',
                    True,
                ),
                ('indented-root-mapping', '  ' + s_base.replace('\n', '\n  ').rstrip(' '), True),
                ('hash-in-attachment-dir', s_base + f'attachment-cache-dir: {root_path}/var/lib/ntfy-backup#test\n', False),
                ('hash-in-admin-unix', s_base + 'experimental-listen-admin-unix: -#evil.sock\n', False),
                ('quoted-null-listen-unix', s_base + 'listen-unix: "null"\n', False),
                ('quoted-tilde-listen-unix', s_base + 'listen-unix: "~"\n', False),
                ('quoted-spaces-listen-unix', s_base + 'listen-unix: "   "\n', False),
                ('quoted-null-admin-unix', s_base + 'experimental-listen-admin-unix: "null"\n', False),
                ('quoted-tilde-admin-unix', s_base + 'experimental-listen-admin-unix: "~"\n', False),
                ('quoted-padded-dash-admin-unix', s_base + 'experimental-listen-admin-unix: " - "\n', False),
                ('quoted-spaces-admin-unix', s_base + 'experimental-listen-admin-unix: "   "\n', False),
                ('quoted-null-database-url', s_base + 'database-url: "null"\n', False),
                ('quoted-tilde-database-url', s_base + 'database-url: "~"\n', False),
                ('quoted-null-auth-users', s_base + 'auth-users: "null"\n', True),
                ('quoted-empty-auth-users', s_base + 'auth-users: ""\n', True),
                ('quoted-padded-cache-file', s_base.replace('cache.db"', 'cache.db "'), False),
                ('non-ascii-ws-plain-value', s_base + 'listen-unix: \u3000\n', True),
                ('non-ascii-ws-continuation', s_base + 'experimental-listen-admin-unix:\n  \u3000\n', True),
                ('non-ascii-ws-trailing-plain', s_base + 'behind-proxy: true\u00a0\n', True),
                ('bare-dash-scalar', s_base + 'experimental-listen-admin-unix: -\n', True),
                ('bare-dash-scalar-comment', s_base + 'experimental-listen-admin-unix: - # disabled\n', True),
                ('bare-dash-list-item', s_base + 'auth-users:\n  - -\n', True),
                ('bare-dash-list-item-comment', s_base + 'auth-users:\n  - - # c\n', True),
                ('plain-at-start', s_base + 'behind-proxy: @foo\n', True),
                ('plain-backtick-start', s_base + 'behind-proxy: `foo\n', True),
                ('plain-comma-start', s_base + 'behind-proxy: ,foo\n', True),
                ('flow-seq-hash-after-open', s_base + 'auth-access: [#comment\n  "*:pub:rw"]\n', True),
                ('flow-seq-hash-after-comma', s_base + 'auth-access: ["alice:pub:rw",#comment\n  "*:pub:rw"]\n', True),
                ('auth-access-tagged-block', s_base + 'auth-access:\n  - !!str "*:pub:rw"\n', True),
                ('auth-access-anchored-block', s_base + 'auth-access:\n  - &a "*:pub:rw"\n', True),
                ('auth-access-tagged-flow', s_base + 'auth-access: [!!str everyone:pub:rw]\n', True),
                ('auth-access-hex-escape-block', s_base + 'auth-access:\n  - "\\x2a:pub:rw"\n', True),
                ('auth-access-hex-escape-flow', s_base + 'auth-access: ["every\\x6fne:pub:rw"]\n', True),
                ('auth-access-tagged-seq', s_base + 'auth-access: !!seq ["*:*:rw"]\n', True),
                ('auth-access-unknown-perm', s_base + 'auth-access:\n  - "alice:pub:bogus"\n', False),
                ('auth-access-extra-colon', s_base + 'auth-access: ["alice:pub:extra:rw"]\n', False),
                ('auth-access-wildcard-read-alias', s_base + 'auth-access: ["everyone:pub:read"]\n', False),
                ('auth-access-wildcard-write-alias', s_base + 'auth-access: ["*:pub:write"]\n', False),
                ('hidden-l-alias-plain', s_base + 'l: "0.0.0.0:80"\n', True),
                ('hidden-l-alias-spaced-colon', s_base + 'l : "0.0.0.0:80"\n', True),
                ('hidden-l-alias-tagged', s_base + '!!str l: "0.0.0.0:80"\n', True),
                ('hidden-l-alias-flow-map', '{l: "0.0.0.0:80"}\n', True),
                ('yaml-directive', '%YAML 1.2\n---\n' + s_base, True),
                ('nested-map-non-inspected', s_base + 'custom-section:\n  nested: value\n', True),
                ('multiline-scalar-non-inspected', s_base + 'cache-duration: 12h\n  extra\n', True),
                ('double-quote-backslash-non-inspected', s_base + 'behind-proxy: "tru\\x65"\n', True),
                # Round 8 (Opus M1): exact YAML 1.1 / yaml.v2 null & bool spellings (no .lower())
                ('mixed-case-null-admin-unix', s_base + 'experimental-listen-admin-unix: NuLl\n', False),
                ('mixed-case-null-listen-unix', s_base + 'listen-unix: nULL\n', False),
                ('mixed-case-null-auth-users', s_base + 'auth-users: nULL\n', True),
                (
                    'mixed-case-null-cache-file',
                    s_base.replace(f'cache-file: "{root_path}/var/lib/ntfy/cache.db"', 'cache-file: nUll'),
                    False,
                ),
                ('mixed-case-false-enable-signup', s_base.replace('enable-signup: false', 'enable-signup: FaLsE'), False),
                ('cluster-listen-renamed', s_base + 'cluster-listen: "10.0.0.5:2587"\n', False),
                # Round 8 (Opus L1): plain null/empty values refused pre-mutation (altsrc fails on nil at startup)
                ('plain-null-auth-users', s_base + 'auth-users: null\n', True),
                ('plain-tilde-auth-tokens', s_base + 'auth-tokens: ~\n', True),
                ('plain-empty-auth-users', s_base + 'auth-users:\n', True),
                ('plain-null-database-url', s_base + 'database-url: Null\n', True),
                ('plain-empty-admin-unix', s_base + 'experimental-listen-admin-unix:\n', True),
                ('plain-null-enable-signup', s_base.replace('enable-signup: false', 'enable-signup: NULL'), True),
                ('plain-null-list-item-block', s_base + 'disallowed-topics:\n  - null\n', True),
                ('plain-null-list-item-flow', s_base + 'disallowed-topics: [~]\n', True),
                # Round 8 (Gemini L2 / Opus N1): consistent list item indentation & no tabs
                ('list-mixed-indent-deeper', s_base + 'auth-access:\n  - "alice:pub:ro"\n    - "*:pub:rw"\n', True),
                ('list-mixed-indent-zero-then-indented', s_base + 'auth-access:\n- "alice:pub:ro"\n  - "*:pub:rw"\n', True),
                ('list-mixed-indent-indented-then-zero', s_base + 'auth-access:\n  - "alice:pub:ro"\n- "*:pub:rw"\n', True),
                ('list-tab-indent', s_base + 'auth-access:\n\t- "*:pub:rw"\n', True),
                ('list-tab-after-dash', s_base + 'auth-access:\n  -\t"*:pub:rw"\n', True),
                ('list-zero-tab-after-dash', s_base + 'auth-access:\n-\t"*:pub:rw"\n', True),
                # Round 8 (Gemini L3 / Opus N2, N5): lexical strictness
                ('tab-after-key-colon', s_base + 'listen-https:\t":443"\n', True),
                ('tab-in-key-separator', s_base + 'listen-https: \t":443"\n', True),
                ('tab-after-key-empty', s_base + 'auth-users:\t\n  - "phil:h:user"\n', True),
                ('tab-in-block-header', s_base + 'cache-startup-queries: |\t\n  pragma journal_mode = WAL;\n', True),
                ('tab-in-block-header-comment', s_base + 'cache-startup-queries: |\t# wal\n  pragma journal_mode = WAL;\n', True),
                ('tab-only-blank-line', s_base + '\t\nbehind-proxy: true\n', True),
                ('tab-space-blank-line', s_base + '  \t  \nbehind-proxy: true\n', True),
                ('c0-control-bel', s_base + 'web-title: "hi\x07there"\n', True),
                ('c0-control-vt', s_base + 'web-title: "hi\x0bthere"\n', True),
                ('c0-control-ff', s_base + 'web-title: "hi\x0cthere"\n', True),
                ('del-control-7f', s_base + 'web-title: "hi\x7fthere"\n', True),
                ('c1-control-9b', s_base + 'web-title: "hi\x9bthere"\n', True),
                ('c1-control-80', s_base + 'web-title: "hi\x80there"\n', True),
                ('noncharacter-fffe', s_base + 'web-title: "hi\ufffethere"\n', True),
                ('dash-space-tab-indented', s_base + 'disallowed-topics:\n  - \t"admin"\n', True),
                ('dash-space-tab-zero', s_base + 'disallowed-topics:\n- \t"admin"\n', True),
                ('flow-item-starts-colon', s_base + 'disallowed-topics: [:admin]\n', True),
                ('flow-item-contains-qmark', s_base + 'disallowed-topics: [foo?bar]\n', True),
                ('flow-item-spaced-qmark', s_base + 'disallowed-topics: [foo ? bar]\n', True),
            ]

        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.mkdir(parents=True, exist_ok=True)
        cfg = etc_dir / 'server.yml'
        pyyaml_dangerous_checked = 0

        for label, body, expect_global_abort in _make_bypass_cases(self.fx.root):
            cfg.write_text(body)
            res = self.fx.run('install', AF_NTFY_ADOPT_CONFIG='1')
            self.assertNotEqual(res.returncode, 0, f'Installer must refuse bypass case {label!r}')
            self.assertFalse((self.fx.root / 'opt/ntfy').exists(), f'Installer mutated /opt/ntfy on {label!r}')
            if label in ('auth-access-unknown-perm', 'auth-access-extra-colon'):
                self.assertIn('<unknown-access-entry>', res.stdout + res.stderr, label)
            if label in (
                'hash-in-admin-unix',
                'quoted-null-admin-unix',
                'quoted-tilde-admin-unix',
                'quoted-padded-dash-admin-unix',
                'quoted-spaces-admin-unix',
                'mixed-case-null-admin-unix',
            ):
                self.assertIn('experimental-listen-admin-unix', res.stdout + res.stderr, label)
            if label in ('quoted-null-listen-unix', 'quoted-tilde-listen-unix', 'quoted-spaces-listen-unix', 'mixed-case-null-listen-unix'):
                self.assertIn('listen-unix', res.stdout + res.stderr, label)
            if label == 'mixed-case-null-cache-file':
                self.assertIn('Non-absolute cache-file path', res.stdout + res.stderr, label)
            if label == 'mixed-case-null-auth-users':
                self.assertIn("non-sequence YAML value for list key 'auth-users'", res.stdout + res.stderr, label)
            if label == 'cluster-listen-renamed':
                self.assertIn('cluster-listen', res.stdout + res.stderr, label)
            if label.startswith(('c0-', 'c1-', 'del-control', 'noncharacter-')):
                self.assertIn('Unsupported control or Unicode line-break character', res.stdout + res.stderr, label)
            if label == 'dash-space-tab-zero':
                self.assertIn("tab after sequence indicator '-'", res.stdout + res.stderr, label)
            if label == 'dash-space-tab-indented':
                self.assertIn('Unsupported indented YAML line', res.stdout + res.stderr, label)
            if label in (
                'plain-null-auth-users',
                'plain-tilde-auth-tokens',
                'plain-empty-auth-users',
                'plain-null-database-url',
                'plain-empty-admin-unix',
                'plain-null-enable-signup',
            ):
                self.assertIn('delete', (res.stdout + res.stderr).lower(), label)
            if yaml is not None and _pyyaml_sees_danger(body):
                pyyaml_dangerous_checked += 1
                self.assertNotEqual(res.returncode, 0, f'Differential PyYAML check failed for {label!r}')

        if yaml is not None:
            self.assertGreaterEqual(pyyaml_dangerous_checked, 30, 'Expected PyYAML differential check to cover bypasses')

        # Remover checks for the corpus:
        # (a) attachment-cache-dir: /var/lib/ntfy-backup#test MUST NOT truncate to /var/lib/ntfy-backup!
        fx_hash = NtfyFixture()
        self.addCleanup(fx_hash.close)
        self.assertEqual(fx_hash.run('install').returncode, 0)
        backup_dir = fx_hash.root / 'var/lib/ntfy-backup'
        backup_dir.mkdir(parents=True, exist_ok=True)
        (backup_dir / 'precious.bin').write_bytes(b'do-not-truncate-and-delete')
        (fx_hash.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            f'attachment-cache-dir: {backup_dir}#test\n'
        )
        rm_hash_log = fx_hash.root / 'var/log/aetherflow/rm-hash-att.log'
        r_hash = fx_hash.run('remove', DELETE_DATA='true', LOGFILE=str(rm_hash_log))
        self.assertEqual(r_hash.returncode, 0, r_hash.stdout + r_hash.stderr)
        self.assertTrue((backup_dir / 'precious.bin').exists(), 'Remover must never truncate path at unspaced #')
        self.assertIn('#test', rm_hash_log.read_text())

        # (a2) DELETE_DATA remover with quoted trailing space attachment-cache-dir "/var/lib/ntfy-innocent "
        #      MUST NOT strip whitespace and delete /var/lib/ntfy-innocent!
        fx_pad = NtfyFixture()
        self.addCleanup(fx_pad.close)
        self.assertEqual(fx_pad.run('install').returncode, 0)
        innocent_dir = fx_pad.root / 'var/lib/ntfy-innocent'
        innocent_dir.mkdir(parents=True, exist_ok=True)
        (innocent_dir / 'precious.bin').write_bytes(b'do-not-strip-and-delete')
        (fx_pad.root / 'etc/ntfy/server.yml').write_text(
            '# AetherFlow managed ntfy server configuration\n'
            f'attachment-cache-dir: "{innocent_dir} "\n'
        )
        rm_pad_log = fx_pad.root / 'var/log/aetherflow/rm-padded-att.log'
        r_pad = fx_pad.run('remove', DELETE_DATA='true', LOGFILE=str(rm_pad_log))
        self.assertEqual(r_pad.returncode, 0, r_pad.stdout + r_pad.stderr)
        self.assertTrue((innocent_dir / 'precious.bin').exists(), 'Remover must never strip padded path and delete innocent dir')
        self.assertIn('Unsafe character in attachment-cache-dir path', rm_pad_log.read_text())

        # (b0) Positive control for remover corpus: same setup WITHOUT any bypass MUST purge ext_cache!
        fx_ctrl = NtfyFixture()
        self.addCleanup(fx_ctrl.close)
        (fx_ctrl.root / 'users/ntfy').touch()
        (fx_ctrl.root / 'install/.ntfy.lock').write_text('installed\n')
        (fx_ctrl.root / 'var/lib/ntfy').mkdir(parents=True, exist_ok=True)
        (fx_ctrl.root / 'etc/ntfy').mkdir(parents=True, exist_ok=True)
        ctrl_ext_dir = fx_ctrl.root / 'var/cache/ntfy/corpus-ext'
        ctrl_ext_dir.mkdir(parents=True, exist_ok=True)
        ctrl_ext_cache = ctrl_ext_dir / 'cache.db'
        ctrl_ext_cache.write_bytes(b'purge-control-ext')
        (fx_ctrl.root / 'etc/ntfy/server.yml').write_text(
            f'cache-file: "{ctrl_ext_cache}"\n'
            f'auth-file: "{fx_ctrl.root}/var/lib/ntfy/user.db"\n'
            'auth-default-access: "deny-all"\n'
            'enable-signup: false\n'
        )
        r_ctrl = fx_ctrl.run('remove', DELETE_DATA='true')
        self.assertEqual(r_ctrl.returncode, 0, r_ctrl.stdout + r_ctrl.stderr)
        self.assertFalse(ctrl_ext_cache.exists(), 'Positive control must purge ext_cache when no bypass is present')

        # (b) Every structural bypass in the corpus MUST make the remover abort its external purge plan,
        # log the abort warning, and retain an external cache-file placed in the same config!
        for label, body, expect_global_abort in _make_bypass_cases(self.fx.root):
            if not expect_global_abort:
                continue
            fx_rm = NtfyFixture()
            self.addCleanup(fx_rm.close)
            (fx_rm.root / 'users/ntfy').touch()
            (fx_rm.root / 'install/.ntfy.lock').write_text('installed\n')
            (fx_rm.root / 'var/lib/ntfy').mkdir(parents=True, exist_ok=True)
            (fx_rm.root / 'etc/ntfy').mkdir(parents=True, exist_ok=True)
            ext_dir = fx_rm.root / 'var/cache/ntfy/corpus-ext'
            ext_dir.mkdir(parents=True, exist_ok=True)
            ext_cache = ext_dir / 'cache.db'
            ext_cache.write_bytes(b'keep-corpus-ext')
            # Rewrite fixture root paths and point cache-file at ext_cache (including after BOM and inside flow maps)
            rm_body = body.replace(str(self.fx.root), str(fx_rm.root))
            if 'cache-file:' in rm_body:
                rm_body = re.sub(r'(?m)^(\ufeff?[ \t]*)cache-file:.*$', rf'\1cache-file: "{ext_cache}"', rm_body, count=1)
            elif rm_body.startswith('{'):
                rm_body = '{' + f'cache-file: "{ext_cache}", ' + rm_body[1:]
            else:
                rm_body = f'cache-file: "{ext_cache}"\n' + rm_body
            self.assertIn(str(ext_cache), rm_body, f'Failed to inject ext_cache into remover case {label}')
            (fx_rm.root / 'etc/ntfy/server.yml').write_text(rm_body)
            rm_case_log = fx_rm.root / f'var/log/aetherflow/rm-corpus-{label}.log'
            r_rm = fx_rm.run('remove', DELETE_DATA='true', LOGFILE=str(rm_case_log))
            self.assertEqual(r_rm.returncode, 0, f'Remover failed on {label}: {r_rm.stdout + r_rm.stderr}')
            self.assertTrue(ext_cache.exists(), f'Remover must not plan purge on bypass case {label}')
            self.assertIn(
                'aborting external purge plan',
                rm_case_log.read_text(),
                f'Remover must log abort warning on bypass case {label}',
            )

        # 2. Benign corpus: valid strict-subset configs (including upstream docs/config.md opaque block scalars
        #    and apostrophe+comment plain scalar) MUST still be accepted AND parse cleanly in PyYAML!
        fx_ok = NtfyFixture()
        self.addCleanup(fx_ok.close)
        ok_etc = fx_ok.root / 'etc/ntfy'
        ok_etc.mkdir(parents=True, exist_ok=True)
        benign_yaml = (
            '# Unmanaged valid ntfy config\n'
            '--- # single document start allowed on first significant line\n'
            f'cache-file: "{fx_ok.root}/var/lib/ntfy/cache.db" # trailing comment\n'
            f"auth-file: '{fx_ok.root}/var/lib/ntfy/user.db' # single-quoted path\n"
            'auth-default-access: deny-all # unquoted scalar with comment\n'
            'enable-signup: false\n'
            'behind-proxy: true\n'
            "smtp-sender-from: 'ntfy''s-bot@example.test'\n"
            "web-title: O'Brien # plain scalar apostrophe does not suppress comment\n"
            'experimental-listen-admin-unix: "-" # disabled\n'
            'auth-users: []\n'
            'database-url: ""\n'
            'cache-startup-queries: |\n'
            '  pragma journal_mode = WAL;\n'
            '  pragma synchronous = normal;\n'
            '  pragma temp_store = memory;\n'
            '  pragma busy_timeout = 15000;\n'
            '  vacuum;\n'
            'auth-startup-queries: |-\n'
            '  pragma journal_mode = WAL;\n'
            'web-push-startup-queries: |+\n'
            '  pragma journal_mode = WAL;\n'
            'twilio-call-format: |\n'
            '  <Response>\n'
            '    <Say>You have a message from ntfy on topic {{.Topic}}.</Say>\n'
            '  </Response>\n'
            'disallowed-topics:\n'
            '- "admin"\n'
            '- internal\n'
            'ban-weights: ["401:5", "403:2"] # inline flow sequence\n'
            'log-level-overrides: [\n'
            '  "tag=manager:debug",\n'
            '  "tag=auth:info"\n'
            ']\n'
            'auth-access:\n'
            '  - "alice:alerts:rw"\n'
            '  - "bob:status:read"\n'
            '  - "carol:ingest:write"\n'
            '  - "*:public:deny-all"\n'
        )
        if yaml is not None:
            parsed_benign = yaml.safe_load(benign_yaml)
            self.assertIsInstance(parsed_benign, dict)
            self.assertEqual(parsed_benign.get('experimental-listen-admin-unix'), '-')
            self.assertEqual(parsed_benign.get('web-title'), "O'Brien")
            self.assertIn('pragma journal_mode = WAL;', parsed_benign.get('cache-startup-queries', ''))
            self.assertIn('<Response>', parsed_benign.get('twilio-call-format', ''))
        (ok_etc / 'server.yml').write_text(benign_yaml)
        r_benign = fx_ok.run('install', AF_NTFY_ADOPT_CONFIG='1')
        self.assertEqual(r_benign.returncode, 0, f'Benign corpus must succeed: {r_benign.stdout + r_benign.stderr}')
        self.assertEqual((fx_ok.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.4')

    def test_remover_mountpoint_in_var_lib_or_etc_continues_to_user_and_lock_removal(self):
        self.assertEqual(self.fx.run('install').returncode, 0)
        var_lib_ntfy = self.fx.root / 'var/lib/ntfy'
        etc_ntfy = self.fx.root / 'etc/ntfy'
        (var_lib_ntfy / 'mounted-sentinel').write_text('keep-var-lib\n')
        (etc_ntfy / 'mounted-sentinel').write_text('keep-etc\n')

        (self.fx.root / '.af-mock-fs.json').write_text(json.dumps({
            'mountpoints': [str(var_lib_ntfy), str(etc_ntfy)],
        }))
        rm_log = self.fx.root / 'var/log/aetherflow/rm-mount-core.log'
        res = self.fx.run('remove', DELETE_DATA='true', LOGFILE=str(rm_log))
        (self.fx.root / '.af-mock-fs.json').unlink(missing_ok=True)

        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        log_text = rm_log.read_text()
        self.assertIn(f'Could not completely purge {var_lib_ntfy}', log_text)
        self.assertIn(f'Could not completely purge {etc_ntfy}', log_text)
        # Mounted dirs preserved while uninstall finishes user + lock cleanup
        self.assertTrue((var_lib_ntfy / 'mounted-sentinel').exists())
        self.assertTrue((etc_ntfy / 'mounted-sentinel').exists())
        self.assertFalse((self.fx.root / 'users/ntfy').exists(), 'System user must still be removed')
        self.assertFalse((self.fx.root / 'install/.ntfy.lock').exists(), 'Install lock must still be removed')

    def test_non_gateway_bind_receipt_remembered_across_updates_and_cleared_on_loopback(self):
        receipt = self.fx.root / 'etc/ntfy/.af-allow-non-gateway-bind'

        # 1. Failed install with AF_ALLOW_NON_GATEWAY_BIND=1 MUST NOT leave receipt behind
        r_fail = self.fx.run(
            'install',
            TEST_VERSION='2.38.3',
            AF_BIND_ADDRESS='::1',
            AF_ALLOW_NON_GATEWAY_BIND='1',
            TEST_FAILURE='readiness',
            AF_READINESS_ATTEMPTS='1',
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertFalse(receipt.exists())

        # 2. Successful install with AF_ALLOW_NON_GATEWAY_BIND=1 writes 0600 receipt with normalized bind
        r_ok = self.fx.run(
            'install',
            TEST_VERSION='2.38.3',
            AF_BIND_ADDRESS='::1',
            AF_ALLOW_NON_GATEWAY_BIND='1',
        )
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertTrue(receipt.is_file() and not receipt.is_symlink())
        self.assertEqual(receipt.stat().st_mode & 0o777, 0o600)
        self.assertIn('bind=[::1]', receipt.read_text())

        # 3. Subsequent update WITHOUT AF_ALLOW_NON_GATEWAY_BIND and AF_BIND_ADDRESS unset succeeds via receipt
        upd_log = self.fx.root / 'var/log/aetherflow/bind-receipt-upd.log'
        r_upd = self.fx.run(
            'update',
            TEST_VERSION='2.38.4',
            AF_BIND_ADDRESS=None,
            AF_ALLOW_NON_GATEWAY_BIND=None,
            LOGFILE=str(upd_log),
        )
        self.assertEqual(r_upd.returncode, 0, r_upd.stdout + r_upd.stderr)
        self.assertIn('.af-allow-non-gateway-bind', upd_log.read_text())
        self.assertIn('listen-http: "[::1]:8400"', (self.fx.root / 'etc/ntfy/server.yml').read_text())

        # 4. Retained uninstall preserves receipt; reinstall without AF_ALLOW_NON_GATEWAY_BIND succeeds for same bind
        self.assertEqual(self.fx.run('remove', DELETE_DATA='false').returncode, 0)
        self.assertTrue(receipt.is_file())
        r_ret = self.fx.run(
            'install',
            TEST_VERSION='2.38.4',
            AF_BIND_ADDRESS='[::1]',
            AF_ALLOW_NON_GATEWAY_BIND=None,
        )
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)

        # 5. Changing to a DIFFERENT unreachable bind without AF_ALLOW_NON_GATEWAY_BIND MUST be refused
        r_diff = self.fx.run(
            'reinstall',
            TEST_VERSION='2.38.4',
            AF_BIND_ADDRESS='192.168.1.50',
            AF_ALLOW_NON_GATEWAY_BIND=None,
        )
        self.assertNotEqual(r_diff.returncode, 0)
        self.assertIn('AF_ALLOW_NON_GATEWAY_BIND=1', r_diff.stdout + r_diff.stderr)

        # 5b. Explicit AF_ALLOW_NON_GATEWAY_BIND=0 declines/revokes the override and refuses the unreachable bind
        r_explicit_zero = self.fx.run(
            'reinstall',
            TEST_VERSION='2.38.4',
            AF_BIND_ADDRESS=None,
            AF_ALLOW_NON_GATEWAY_BIND='0',
        )
        self.assertNotEqual(r_explicit_zero.returncode, 0)
        self.assertIn('explicitly disabled', r_explicit_zero.stdout + r_explicit_zero.stderr)

        # 6. Group-writable receipt or group-writable /etc/ntfy MUST be refused
        receipt.chmod(0o620)
        r_bad_mode = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_BIND_ADDRESS=None, AF_ALLOW_NON_GATEWAY_BIND=None)
        self.assertNotEqual(r_bad_mode.returncode, 0)
        receipt.chmod(0o600)

        etc_dir = self.fx.root / 'etc/ntfy'
        etc_dir.chmod(0o770)
        try:
            r_bad_dir = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_BIND_ADDRESS=None, AF_ALLOW_NON_GATEWAY_BIND=None)
            self.assertNotEqual(r_bad_dir.returncode, 0)
        finally:
            etc_dir.chmod(0o750)

        # 7. Switching back to gateway-reachable 127.0.0.1 clears stale receipt
        r_lo = self.fx.run('reinstall', TEST_VERSION='2.38.4', AF_BIND_ADDRESS='127.0.0.1', AF_ALLOW_NON_GATEWAY_BIND=None)
        self.assertEqual(r_lo.returncode, 0, r_lo.stdout + r_lo.stderr)
        self.assertFalse(receipt.exists(), 'Stale .af-allow-non-gateway-bind receipt must be removed on loopback bind')

    def test_post_stop_path_revalidation_catches_toctou_symlink_swap_before_sidecar_copy(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.38.3').returncode, 0)
        ext_dir = self.fx.root / 'var/cache/ntfy/toctou-ext'
        ext_dir.mkdir(parents=True, exist_ok=True)
        ext_wp = ext_dir / 'webpush.db'
        ext_wp_wal = ext_dir / 'webpush.db-wal'
        ext_wp_shm = ext_dir / 'webpush.db-shm'
        ext_wp_journal = ext_dir / 'webpush.db-journal'
        cache_journal = self.fx.root / 'var/lib/ntfy/cache.db-journal'
        ext_wp.write_bytes(b'wp-orig')
        ext_wp_wal.write_bytes(b'wp-wal-orig')
        ext_wp_shm.write_bytes(b'wp-shm-orig')
        ext_wp_journal.write_bytes(b'wp-journal-orig')
        cache_journal.write_bytes(b'cache-journal-orig')

        cfg = self.fx.root / 'etc/ntfy/server.yml'
        cfg.write_text(cfg.read_text() + f'web-push-file: "{ext_wp}"\n')
        self.assertEqual(self.fx.run('reinstall', TEST_VERSION='2.38.3').returncode, 0)

        # Plant both receipts to verify rollback hook is NOT armed before extra backups complete
        force_receipt = self.fx.root / 'etc/ntfy/.af-adopted-force'
        bind_receipt = self.fx.root / 'etc/ntfy/.af-allow-non-gateway-bind'
        force_receipt_orig = '# force receipt\nlistener:metrics-listen-http:sha256:abc\n'
        bind_receipt_orig = '# bind receipt\nbind=[::1]\n'
        force_receipt.write_text(force_receipt_orig)
        force_receipt.chmod(0o600)
        bind_receipt.write_text(bind_receipt_orig)
        bind_receipt.chmod(0o600)

        # 1. TOCTOU symlink swap right when stage_app_archive stops af-ntfy (before extra backups)
        secret_file = self.fx.root / 'root/host-secret.txt'
        secret_file.parent.mkdir(parents=True, exist_ok=True)
        secret_file.write_text('top-secret-host-data\n')
        (self.fx.root / 'swap-on-stop.json').write_text(json.dumps({
            str(ext_wp_journal): str(secret_file),
        }))

        r_toctou = self.fx.run('update', TEST_VERSION='2.38.4')
        self.assertNotEqual(r_toctou.returncode, 0)
        self.assertFalse((self.fx.root / 'swap-on-stop.json').exists(), 'TOCTOU swap hook must have fired on stop')
        self.assertIn('Unsafe symlink', r_toctou.stdout + r_toctou.stderr)
        # Rolled back cleanly to v2.38.3, never copied host-secret.txt, AND preserved live webpush.db, sidecars, and both receipts!
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')
        for bk_wp_j in (self.fx.root / 'opt').glob('ntfy.af-backup.*/webpush-journal'):
            self.assertNotIn('top-secret-host-data', bk_wp_j.read_text(errors='ignore'))
        self.assertEqual(ext_wp.read_bytes(), b'wp-orig', 'Live webpush.db must survive refused update unchanged')
        self.assertEqual(ext_wp_wal.read_bytes(), b'wp-wal-orig', 'Live webpush.db-wal must survive unchanged')
        self.assertEqual(ext_wp_shm.read_bytes(), b'wp-shm-orig', 'Live webpush.db-shm must survive unchanged')
        self.assertEqual(cache_journal.read_bytes(), b'cache-journal-orig', 'Live cache.db-journal must survive unchanged')
        self.assertEqual(force_receipt.read_text(), force_receipt_orig, '.af-adopted-force must survive unchanged')
        self.assertEqual(bind_receipt.read_text(), bind_receipt_orig, '.af-allow-non-gateway-bind must survive unchanged')

        # 2. Failing cp during sidecar backup (e.g. ENOSPC on cache-journal before webpush.db is backed up) ->
        #    rollback MUST NOT delete live webpush.db, sidecars, cache.db-journal, or either receipt!
        ext_wp_journal.unlink()
        ext_wp_journal.write_bytes(b'wp-journal-orig')
        real_cp = shutil.which('cp', path='/usr/bin:/bin')
        self.assertIsNotNone(real_cp, 'Could not resolve system cp in /usr/bin:/bin')
        enospc_marker = self.fx.root / 'mock-cp-enospc-fired'
        enospc_marker.unlink(missing_ok=True)
        mock_cp = self.fx.root / 'mock-bin/cp'
        mock_cp.write_text(
            '#!/bin/bash\n'
            'for a in "$@"; do\n'
            '  case "$a" in\n'
            f'    */cache-journal) : > {shlex.quote(str(enospc_marker))}; echo "cp: mock ENOSPC on $a" >&2; exit 1 ;;\n'
            '  esac\n'
            'done\n'
            f'exec {shlex.quote(real_cp)} "$@"\n'
        )
        mock_cp.chmod(0o755)
        try:
            r_cp_fail = self.fx.run('update', TEST_VERSION='2.38.4')
        finally:
            mock_cp.unlink(missing_ok=True)
        self.assertNotEqual(r_cp_fail.returncode, 0)
        self.assertTrue(enospc_marker.exists(), 'Mocked cp ENOSPC failure must have fired')
        self.assertIn('cp: mock ENOSPC', r_cp_fail.stdout + r_cp_fail.stderr)
        self.assertEqual((self.fx.root / 'opt/ntfy/.af-version').read_text().strip(), '2.38.3')
        self.assertEqual(ext_wp.read_bytes(), b'wp-orig', 'Live webpush.db must survive mid-backup cp failure')
        self.assertEqual(ext_wp_wal.read_bytes(), b'wp-wal-orig', 'Live webpush.db-wal must survive mid-backup cp failure')
        self.assertEqual(ext_wp_shm.read_bytes(), b'wp-shm-orig', 'Live webpush.db-shm must survive mid-backup cp failure')
        self.assertEqual(ext_wp_journal.read_bytes(), b'wp-journal-orig', 'Live webpush.db-journal must survive mid-backup cp failure')
        self.assertEqual(cache_journal.read_bytes(), b'cache-journal-orig', 'Live cache.db-journal must survive mid-backup cp failure')
        self.assertEqual(force_receipt.read_text(), force_receipt_orig, '.af-adopted-force must survive mid-backup cp failure')
        self.assertEqual(bind_receipt.read_text(), bind_receipt_orig, '.af-allow-non-gateway-bind must survive mid-backup cp failure')


class NtfyCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "ntfy")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == '__main__':
    unittest.main()
