#!/usr/bin/env python3
"""Lifecycle and security regression tests for the native Vikunja marketplace package."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import zipfile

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
root = Path(os.environ.get('TEST_ROOT') or DEFAULT_ROOT)
env_file = root / '.af-test-env.json'
snap = json.loads(env_file.read_text()) if env_file.exists() else {}
ownership_file = root / 'ownership.json'


def cfg(key, default=''):
    return os.environ.get(key, snap.get(key, default))


def load_ownership():
    if ownership_file.exists():
        return json.loads(ownership_file.read_text())
    return {}


def save_ownership(data):
    ownership_file.write_text(json.dumps(data))


def record_chown(spec, targets, recursive=False, no_deref=False):
    data = load_ownership()
    owner, _, group = spec.partition(':')
    group = group or owner
    for t in targets:
        p = Path(t)
        if no_deref:
            effective = p.parent.resolve() / p.name
        elif not recursive:
            effective = p.resolve()
        else:
            effective = p
        data[str(effective)] = [owner, group]
        if recursive and effective.is_dir() and not effective.is_symlink():
            for dirpath, dirnames, filenames in os.walk(effective):
                data[dirpath] = [owner, group]
                for name in dirnames + filenames:
                    data[os.path.join(dirpath, name)] = [owner, group]
    save_ownership(data)


def check_reachable_by_user(target_path, user, group, want_read=False, want_exec=False, want_write=False):
    ownership = load_ownership()
    scratch = cfg('AF_JOB_SCRATCH_ROOT', '')
    p = Path(target_path)
    resolved_str = str(p)
    if scratch and (resolved_str == scratch or resolved_str.startswith(scratch.rstrip('/') + '/')):
        sys.stderr.write(f'Mock runuser: path {resolved_str} is inside 0700 root scratch {scratch}\n')
        sys.exit(97)
    try:
        rel = p.relative_to(root)
    except ValueError:
        return
    # Verify every intermediate directory inside test root is traversable by (user, group)
    cur = root
    parts = list(rel.parts)
    for idx, part in enumerate(parts):
        cur = cur / part
        if not cur.exists():
            continue
        st = os.lstat(cur)
        mode = stat.S_IMODE(st.st_mode)
        rec_owner, rec_group = ownership.get(str(cur), ['root', 'root'])
        is_last = (idx == len(parts) - 1)
        if not is_last or stat.S_ISDIR(st.st_mode):
            need_x = True
            if rec_owner == user:
                has_x = bool(mode & 0o100)
            elif rec_group == group:
                has_x = bool(mode & 0o010)
            else:
                has_x = bool(mode & 0o001)
            if need_x and not has_x:
                sys.stderr.write(
                    f'Mock runuser: directory {cur} (mode {oct(mode)}, owner {rec_owner}:{rec_group}) '
                    f'is not traversable by {user}:{group}\n'
                )
                sys.exit(98)
        if is_last:
            def has_bit(u_bit, g_bit, o_bit):
                if rec_owner == user:
                    return bool(mode & u_bit)
                if rec_group == group:
                    return bool(mode & g_bit)
                return bool(mode & o_bit)
            if want_read and not has_bit(0o400, 0o040, 0o004):
                sys.stderr.write(
                    f'Mock runuser: path {cur} (mode {oct(mode)}, owner {rec_owner}:{rec_group}) '
                    f'is not readable by {user}:{group}\n'
                )
                sys.exit(98)
            if want_exec and not has_bit(0o100, 0o010, 0o001):
                sys.stderr.write(
                    f'Mock runuser: path {cur} (mode {oct(mode)}, owner {rec_owner}:{rec_group}) '
                    f'is not executable by {user}:{group}\n'
                )
                sys.exit(98)
            if want_write and not has_bit(0o200, 0o020, 0o002):
                sys.stderr.write(
                    f'Mock runuser: path {cur} (mode {oct(mode)}, owner {rec_owner}:{rec_group}) '
                    f'is not writable by {user}:{group}\n'
                )
                sys.exit(98)


command = Path(sys.argv[0]).name
args = sys.argv[1:]
failure = cfg('TEST_FAILURE', '')
version = cfg('TEST_VERSION', '2.8.0')
arch = cfg('TEST_ARCH', 'amd64')
vikunja_arch = {'amd64': 'linux-amd64', 'arm64': 'linux-arm64', 'armhf': 'linux-arm-7'}.get(arch, 'linux-amd64')

if command == 'python3':
    os.execv(REAL_PYTHON3, [REAL_PYTHON3, *args])

with (root / 'commands.jsonl').open('a') as log:
    log.write(json.dumps({'cmd': command, 'args': args}) + '\n')

if command == 'chown':
    flags = []
    pos = []
    after_dd = False
    for a in args:
        if after_dd:
            pos.append(a)
        elif a == '--':
            after_dd = True
        elif a.startswith('-') and a != '-':
            flags.append(a)
        else:
            pos.append(a)
    recursive = any('R' in f for f in flags)
    no_deref = any('h' in f or f == '--no-dereference' for f in flags)
    fail_chown_target = cfg('TEST_FAIL_CHOWN_TARGET', '')
    if fail_chown_target and len(pos) >= 2 and fail_chown_target in pos[1:]:
        touch_file = cfg('TEST_FAIL_CHOWN_TOUCH_FILE', '')
        if touch_file:
            Path(touch_file).write_text('keep-dir-non-empty\n')
        sys.stderr.write(f'Simulated chown failure on {fail_chown_target}\n')
        sys.exit(1)
    if len(pos) >= 2:
        record_chown(pos[0], pos[1:], recursive=recursive, no_deref=no_deref)
elif command == 'stat':
    # Report simulated uid from ownership.json for `stat -c %u [--] <path>`
    fmt = ''
    targets = []
    i = 0
    while i < len(args):
        if args[i] in ('-c', '--format') and i + 1 < len(args):
            fmt = args[i + 1]
            i += 2
        elif args[i].startswith('--format='):
            fmt = args[i].split('=', 1)[1]
            i += 1
        elif args[i] == '--':
            targets.extend(args[i + 1:])
            break
        elif args[i].startswith('-'):
            i += 1
        else:
            targets.append(args[i])
            i += 1
    if fmt == '%u' and len(targets) == 1:
        ownership = load_ownership()
        owner_name = ownership.get(str(Path(targets[0])), ['root', 'root'])[0]
        uid_map = {'root': '0', 'vikunja': '999'}
        print(uid_map.get(owner_name, '1000'))
        sys.exit(0)
    os.execv('/usr/bin/stat', ['/usr/bin/stat', *args])
elif command in ('apt-get', 'useradd', 'usermod', 'userdel', 'groupdel', 'sleep'):
    if command == 'useradd':
        (root / 'users' / args[-1]).parent.mkdir(parents=True, exist_ok=True)
        (root / 'users' / args[-1]).touch()
    elif command == 'userdel':
        (root / 'users' / args[-1]).unlink(missing_ok=True)
elif command == 'runuser':
    target_user = ''
    i = 0
    while i < len(args):
        if args[i] == '-u' and i + 1 < len(args):
            target_user = args[i + 1]
            i += 2
        elif args[i] == '--':
            i += 1
            break
        else:
            i += 1
    inner = args[i:]
    if not target_user or not (root / 'users' / target_user).exists():
        sys.stderr.write(f'runuser: user {target_user} does not exist\n')
        sys.exit(1)
    # Record runuser context for test assertions
    with (root / 'runuser-invocations.jsonl').open('a') as f:
        f.write(json.dumps({
            'user': target_user,
            'cwd': os.getcwd(),
            'env_keys': sorted(os.environ.keys()),
            'inner': inner,
        }) + '\n')
    check_reachable_by_user(os.getcwd(), target_user, target_user, want_read=True, want_exec=True)
    child_env = dict(os.environ)
    if inner and inner[0] == 'env':
        inner = inner[1:]
        if inner and inner[0] in ('-i', '--ignore-environment'):
            child_env = {}
            inner = inner[1:]
        while inner and '=' in inner[0] and not inner[0].startswith('/'):
            k, v = inner[0].split('=', 1)
            child_env[k] = v
            inner = inner[1:]
    if not inner:
        sys.exit(1)
    if 'HOME' in child_env:
        check_reachable_by_user(child_env['HOME'], target_user, target_user, want_read=True, want_exec=True)
    if 'TMPDIR' in child_env:
        check_reachable_by_user(child_env['TMPDIR'], target_user, target_user, want_exec=True)
    bin_path = inner[0]
    if os.path.isabs(bin_path):
        check_reachable_by_user(bin_path, target_user, target_user, want_read=True, want_exec=True)
    elif bin_path == 'python3':
        bin_path = REAL_PYTHON3
    else:
        resolved = shutil.which(bin_path, path=child_env.get('PATH', ''))
        if not resolved:
            sys.stderr.write(f'Mock runuser: executable not found: {bin_path}\n')
            sys.exit(127)
        bin_path = resolved
    for idx, arg in enumerate(inner):
        if arg == '--config' and idx + 1 < len(inner):
            check_reachable_by_user(inner[idx + 1], target_user, target_user, want_read=True)
        elif arg.startswith('--config='):
            check_reachable_by_user(arg.split('=', 1)[1], target_user, target_user, want_read=True)
    if inner[:3] == ['python3', '-I', '-c'] and len(inner) >= 5:
        db_target = inner[4]
        check_reachable_by_user(db_target, target_user, target_user, want_read=True)
        shm_target = db_target + '-shm'
        shm_existed = os.path.exists(shm_target)
        res = subprocess.run([bin_path, *inner[1:]], env=child_env)
        if not shm_existed and os.path.exists(shm_target):
            record_chown(f'{target_user}:{target_user}', [shm_target])
        sys.exit(res.returncode)
    os.execve(bin_path, inner, child_env)
elif command == 'pg_dump':
    with (root / 'db-calls.jsonl').open('a') as f:
        f.write(json.dumps({
            'cmd': 'pg_dump',
            'args': args,
            'has_pgpassword': 'PGPASSWORD' in os.environ,
            'pgpassword': os.environ.get('PGPASSWORD', ''),
        }) + '\n')
    if cfg('TEST_DB_BACKUP_FAIL', '') == 'pg_dump':
        sys.stderr.write('pg_dump: connection failed\n')
        sys.exit(1)
    db_state = root / 'pg-state.sql'
    if db_state.exists():
        sys.stdout.write(db_state.read_text())
    else:
        sys.stdout.write('-- vikunja postgres dump v1\nCREATE TABLE vikunja_marker(v text);\n')
    sys.exit(0)
elif command == 'psql':
    with (root / 'db-calls.jsonl').open('a') as f:
        f.write(json.dumps({
            'cmd': 'psql',
            'args': args,
            'has_pgpassword': 'PGPASSWORD' in os.environ,
            'pgpassword': os.environ.get('PGPASSWORD', ''),
        }) + '\n')
    if cfg('TEST_DB_BACKUP_FAIL', '') == 'psql':
        sys.stderr.write('psql: preflight failed\n')
        sys.exit(1)
    # Handle single-transaction restore vs preflight (--command=ROLLBACK) vs metadata queries
    if '--command=ROLLBACK' in args:
        sys.exit(0)
    if '--single-transaction' in args and '--command=ROLLBACK' not in args:
        if cfg('TEST_DB_RESTORE_FAIL', '') == 'psql':
            sys.stderr.write('psql: restore failed\n')
            sys.exit(1)
        db_file = None
        for arg in args:
            if arg.startswith('--file=') and arg.endswith('/database.sql'):
                db_file = Path(arg.split('=', 1)[1])
        if db_file and db_file.exists():
            (root / 'pg-state.sql').write_text(db_file.read_text())
            (root / 'pg-restored.marker').write_text('restored\n')
        sys.exit(0)
    # Metadata queries from backup_configured_database read SQL from stdin
    sql_in = sys.stdin.read()
    if 'postgres-identity' in sql_in or 'current_database()' in sql_in:
        print('SELECT 1;')
    else:
        print('SELECT 1;')
    sys.exit(0)
elif command == 'mysqldump':
    with (root / 'db-calls.jsonl').open('a') as f:
        f.write(json.dumps({
            'cmd': 'mysqldump',
            'args': args,
            'has_mysql_pwd': 'MYSQL_PWD' in os.environ,
            'mysql_pwd': os.environ.get('MYSQL_PWD', ''),
        }) + '\n')
    if cfg('TEST_DB_BACKUP_FAIL', '') == 'mysqldump':
        sys.exit(1)
    db_state = root / 'mysql-state.sql'
    if db_state.exists():
        sys.stdout.write(db_state.read_text())
    else:
        sys.stdout.write('-- vikunja mysql dump v1\n')
    sys.exit(0)
elif command == 'mysql':
    with (root / 'db-calls.jsonl').open('a') as f:
        f.write(json.dumps({
            'cmd': 'mysql',
            'args': args,
            'has_mysql_pwd': 'MYSQL_PWD' in os.environ,
            'mysql_pwd': os.environ.get('MYSQL_PWD', ''),
        }) + '\n')
    restored_sql = sys.stdin.read()
    if restored_sql:
        (root / 'mysql-state.sql').write_text(restored_sql)
    (root / 'mysql-restored.marker').write_text('restored\n')
    sys.exit(0)
elif command == 'id':
    user = args[-1] if args else ''
    if (root / 'users' / user).exists():
        print('999')
        sys.exit(0)
    sys.exit(1)
elif command == 'getent':
    if len(args) >= 2 and args[0] in ('passwd', 'group'):
        if (root / 'users' / args[1]).exists():
            print(f'{args[1]}:x:999:999::/var/lib/vikunja:/usr/sbin/nologin')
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
    elif sub in ('start', 'restart'):
        if sub == 'restart' and failure == 'restart':
            sys.exit(1)
        if cfg('TEST_MUTATE_PG_ON_START', '') == '1' and not (root / 'pg-restored.marker').exists():
            (root / 'pg-state.sql').write_text('-- mutated schema v2\n')
        if cfg('TEST_MUTATE_MYSQL_ON_START', '') == '1' and not (root / 'mysql-restored.marker').exists():
            (root / 'mysql-state.sql').write_text('-- mutated mysql schema v2\n')
        mutate_shm = cfg('TEST_MUTATE_SHM_PATH', '')
        if mutate_shm and not (root / 'shm-mutated.marker').exists():
            Path(mutate_shm).write_bytes(b'mutated-shm-v2')
            (root / 'shm-mutated.marker').write_text('mutated\n')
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
        lock_existed = (root / 'install/.vikunja.lock').exists()
        with (root / 'readiness-probes.jsonl').open('a') as f:
            f.write(json.dumps({'url': url, 'lock_existed': lock_existed}) + '\n')
        if failure == 'readiness':
            sys.exit(22)
        if not (root / 'systemd-state/af-vikunja.active').exists():
            sys.exit(7)
        if write_out == '%{http_code}':
            print('200')
        else:
            print(json.dumps({
                'version': f'v{version}',
                'auth': {'local': {'enabled': True, 'registration_enabled': False}},
            }))
        sys.exit(0)

    # github_latest_tag redirect probe
    if url == 'https://github.com/go-vikunja/vikunja/releases/latest' and '%{url_effective}' in write_out:
        print(f'https://github.com/go-vikunja/vikunja/releases/tag/v{version}')
        sys.exit(0)

    # GitHub Releases API
    if url.startswith('https://api.github.com/repos/go-vikunja/vikunja/releases/'):
        tag = f'v{version}'
        if '/releases/tags/' in url:
            tag = url.rsplit('/releases/tags/', 1)[1].split('?', 1)[0]
        asset_name = f'vikunja-{tag}-{vikunja_arch}-full.zip'
        archive_path = root / f'releases/{asset_name}'
        if not archive_path.is_file():
            archive_path = root / 'releases/release.zip'
        digest_mode = cfg('TEST_DIGEST_MODE', 'release_json')
        digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
        asset = {
            'name': asset_name,
            'browser_download_url': f'https://github.com/go-vikunja/vikunja/releases/download/{tag}/{asset_name}',
        }
        if digest_mode == 'release_json':
            asset['digest'] = 'sha256:' + digest
        elif digest_mode == 'bad_release_json':
            asset['digest'] = 'sha256:' + ('0' * 64)
        assets = [asset]
        if digest_mode in ('checksums_txt', 'bad_checksums_txt'):
            assets.append({
                'name': 'checksums.txt',
                'browser_download_url': f'https://github.com/go-vikunja/vikunja/releases/download/{tag}/checksums.txt',
            })
        payload = {'tag_name': tag, 'assets': assets}
        if cfg('TEST_LARGE_RELEASE_JSON', '') == '1':
            # Mirror real v2.8.0 GitHub release JSON (> 140 KB, exceeding Linux MAX_ARG_STRLEN 131,072 bytes)
            for idx in range(70):
                assets.append({
                    'name': f'vikunja-{tag}-extra-target-{idx:02d}.tar.gz',
                    'browser_download_url': f'https://github.com/go-vikunja/vikunja/releases/download/{tag}/vikunja-{tag}-extra-target-{idx:02d}.tar.gz',
                    'digest': 'sha256:' + ('a' * 64),
                    'uploader': {'login': 'github-actions[bot]', 'url': 'https://api.github.com/users/github-actions%5Bbot%5D', 'padding': 'x' * 1800},
                })
            payload['body'] = 'Release notes ' + ('y' * 20000)
        encoded = json.dumps(payload)
        if cfg('TEST_LARGE_RELEASE_JSON', '') == '1':
            assert len(encoded.encode('utf-8')) > 140 * 1024
        print(encoded)
        sys.exit(0)

    # Download targets
    if target and target != '/dev/null':
        bare = url.split('?', 1)[0]
        fname = bare.rsplit('/', 1)[-1]
        digest_mode = cfg('TEST_DIGEST_MODE', 'release_json')
        if fname == 'checksums.txt':
            if digest_mode in ('missing_digest',):
                sys.exit(22)
            tag = url.split('/releases/download/', 1)[1].split('/', 1)[0]
            asset_name = f'vikunja-{tag}-{vikunja_arch}-full.zip'
            archive_path = root / f'releases/{asset_name}'
            if not archive_path.is_file():
                archive_path = root / 'releases/release.zip'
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
            archive_path = root / 'releases/release.zip'
        Path(target).parent.mkdir(parents=True, exist_ok=True)
        parent_mode = stat.S_IMODE(os.lstat(Path(target).parent).st_mode)
        with (root / 'download-targets.jsonl').open('a') as f:
            f.write(json.dumps({'target': str(target), 'parent': str(Path(target).parent), 'parent_mode': oct(parent_mode)}) + '\n')
        shutil.copyfile(archive_path, target)
        plant_spec = cfg('TEST_PLANT_SYMLINK_SPEC', '')
        if plant_spec and '->' in plant_spec:
            link_src, link_dst = plant_spec.split('->', 1)
            lp = Path(link_src)
            if lp.is_symlink() or lp.is_file():
                lp.unlink()
            elif lp.is_dir():
                shutil.rmtree(lp)
            lp.parent.mkdir(parents=True, exist_ok=True)
            lp.symlink_to(link_dst)
        sys.exit(0)
    sys.exit(22)
else:
    raise RuntimeError(f'Unexpected mock command: {command} {args}')
'''


MOCK_VIKUNJA_BIN = r'''#!/usr/bin/python3
import json
import os
from pathlib import Path
import re
import sqlite3
import sys
import termios

VERSION = '__BIN_VERSION__'
ROOT = Path('__TEST_ROOT__')
STUB_MODE = __STUB_MODE__

env_file = ROOT / '.af-test-env.json'
snap = json.loads(env_file.read_text()) if env_file.exists() else {}
fail_mode = snap.get('TEST_VIKUNJA_FAIL_MODE', '')

args = sys.argv[1:]
env_keys = sorted(os.environ.keys())
sensitive_keys = [
    k for k in env_keys
    if k in ('MASTER_PASS', 'MASTER_HA1', 'AF_CONFIG_PASS', 'AF_PASS', 'AF_GITHUB_TOKEN', 'VIKUNJA_SEED_PASSWORD')
    or k.startswith('VIKUNJA_')
    or k.startswith('AF_')
]
with (ROOT / 'vikunja-invocations.jsonl').open('a') as f:
    f.write(json.dumps({
        'args': args,
        'is_tty': os.isatty(0),
        'cwd': os.getcwd(),
        'env_keys': env_keys,
        'sensitive_keys': sensitive_keys,
        'has_seed_env': 'VIKUNJA_SEED_PASSWORD' in os.environ,
        'version': VERSION,
    }) + '\n')

if STUB_MODE:
    print(f'Vikunja api version v{VERSION}')
    sys.exit(0)

if args == ['version'] or args == ['--version']:
    print(f'Vikunja api version v{VERSION}')
    print('Built with go1.24.0')
    sys.exit(0)

# Parse global --config flag
config_path = str(ROOT / 'etc/vikunja/config.yml')
rest = []
i = 0
while i < len(args):
    if args[i] == '--config' and i + 1 < len(args):
        config_path = args[i + 1]
        i += 2
    elif args[i].startswith('--config='):
        config_path = args[i].split('=', 1)[1]
        i += 1
    else:
        rest.append(args[i])
        i += 1

if not rest or rest[0] != 'user':
    sys.exit(0)

subcmd = rest[1] if len(rest) > 1 else ''
subargs = rest[2:]


def read_password_via_tty():
    # Mirror golang.org/x/term.ReadPassword(int(os.Stdin.Fd()))
    if not os.isatty(0):
        sys.stderr.write('Error reading password: inappropriate ioctl for device\n')
        sys.exit(1)
    old = termios.tcgetattr(0)
    try:
        new = list(old)
        new[3] &= ~termios.ECHO
        termios.tcsetattr(0, termios.TCSADRAIN, new)
        sys.stdout.write('Enter Password: ')
        sys.stdout.flush()
        pw1 = sys.stdin.readline().rstrip('\r\n')
        sys.stdout.write('\nConfirm Password: ')
        sys.stdout.flush()
        pw2 = sys.stdin.readline().rstrip('\r\n')
        sys.stdout.write('\n')
        sys.stdout.flush()
    finally:
        termios.tcsetattr(0, termios.TCSADRAIN, old)
    if fail_mode == 'mismatch':
        # Mirror upstream pkg/cmd/user.go:165 (log.Critical without os.Exit(1)!)
        sys.stdout.write("CRITICAL Passwords don't match!\n")
        sys.stdout.flush()
        sys.exit(0)
    if fail_mode == 'mismatch_then_success':
        # Upstream v2.9.1 logs the mismatch, carries on, and prints the success banner.
        sys.stdout.write("CRITICAL Passwords don't match!\n")
        sys.stdout.flush()
        return pw1.strip()
    if pw1 != pw2:
        sys.stdout.write("CRITICAL Passwords don't match!\n")
        sys.stdout.flush()
        sys.exit(0)
    return pw1.strip()


def resolve_db_info(cfg_file):
    db_type = 'sqlite'
    db_path = str(ROOT / 'var/lib/vikunja/vikunja.db')
    if cfg_file and Path(cfg_file).is_file():
        in_db = False
        for line in Path(cfg_file).read_text().splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith('#'):
                continue
            indent = len(line) - len(line.lstrip(' \t'))
            if indent == 0:
                in_db = stripped.lower().startswith('database:')
            elif in_db:
                mt = re.match(r'^type\s*:\s*["\']?([^"\'#\s]+)["\']?', stripped, re.I)
                if mt:
                    val = mt.group(1).strip()
                    if val != '~' and val.lower() != 'null':
                        db_type = val
                mp = re.match(r'^path\s*:\s*["\']?([^"\'#]+)["\']?', stripped, re.I)
                if mp:
                    val = mp.group(1).strip()
                    if val != '~' and val.lower() != 'null':
                        db_path = val
    return db_type, db_path


db_type, db_path = resolve_db_info(config_path)

if subcmd == 'list':
    if fail_mode == 'list_fail':
        sys.stderr.write('Error getting users: database unreachable\n')
        sys.exit(1)
    if fail_mode == 'list_fail_stdout':
        sys.stdout.write('2026-12-17T00:00:00Z INFO Initializing Vikunja\n')
        sys.stdout.write('2026-12-17T00:00:01Z CRITICAL fatal: postgres connection refused\n')
        sys.stdout.flush()
        sys.exit(1)
    if fail_mode == 'list_bad_output':
        print('unexpected non-table output')
        sys.exit(0)
    rows = []
    if db_type == 'sqlite':
        if Path(db_path).is_file():
            conn = sqlite3.connect(db_path)
            try:
                has_tbl = conn.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='users'").fetchone()
                if has_tbl:
                    for uid, uname, uemail in conn.execute('SELECT id, username, email FROM users ORDER BY id').fetchall():
                        rows.append((str(uid), uname, uemail))
            finally:
                conn.close()
    else:
        ext_file = ROOT / 'external-users.json'
        if ext_file.exists():
            data = json.loads(ext_file.read_text())
        else:
            data = [{'id': 1, 'username': 'admin', 'email': 'admin@localhost.localdomain', 'password': 'ext-initial-password'}]
        for item in data:
            rows.append((str(item['id']), item['username'], item['email']))
    wrap_cols = snap.get('TEST_WRAP_USER_LIST', '') == '1'
    print('┌────┬──────────┬─────────────────────────────┬────────┬────────┬─────────┬──────────────────────┬──────────────────────┐')
    print('│ ID │ USERNAME │ EMAIL                       │ STATUS │ ISSUER │ SUBJECT │ CREATED              │ UPDATED              │')
    print('├────┼──────────┼─────────────────────────────┼────────┼────────┼─────────┼──────────────────────┼──────────────────────┤')
    for uid, uname, uemail in rows:
        if wrap_cols and (len(uname) > 30 or len(uemail) > 30):
            u_chunks = [uname[k:k + 30] for k in range(0, len(uname), 30)] or ['']
            e_chunks = [uemail[k:k + 30] for k in range(0, len(uemail), 30)] or ['']
            n_lines = max(len(u_chunks), len(e_chunks))
            for idx_line in range(n_lines):
                id_cell = uid if idx_line == 0 else ''
                u_cell = u_chunks[idx_line] if idx_line < len(u_chunks) else ''
                e_cell = e_chunks[idx_line] if idx_line < len(e_chunks) else ''
                st_cell = 'active' if idx_line == 0 else ''
                is_cell = 'local' if idx_line == 0 else ''
                ts_cell = '2026-01-01T00:00:00Z' if idx_line == 0 else ''
                print(f'│ {id_cell:<2} │ {u_cell:<30} │ {e_cell:<30} │ {st_cell:<6} │ {is_cell:<5} │ │ {ts_cell:<20} │ {ts_cell:<20} │')
        else:
            print(f'│ {uid} │ {uname} │ {uemail} │ active │ local │ │ 2026-01-01T00:00:00Z │ 2026-01-01T00:00:00Z │')
    print('└────┴──────────┴─────────────────────────────┴────────┴────────┴─────────┴──────────────────────┴──────────────────────┘')
    sys.exit(0)

if subcmd == 'create' and fail_mode == 'hang':
    import subprocess as _sp, time as _t
    child = _sp.Popen(['/bin/sleep', '60'])
    (ROOT / 'hang-grandchild.pid').write_text(str(child.pid))
    while True:
        _t.sleep(5)


def record_vikunja_owner(*paths):
    own_file = ROOT / 'ownership.json'
    own_data = json.loads(own_file.read_text()) if own_file.exists() else {}
    for p in paths:
        if os.path.exists(p):
            own_data[str(p)] = ['vikunja', 'vikunja']
    own_file.write_text(json.dumps(own_data))


if db_type != 'sqlite':
    ext_file = ROOT / 'external-users.json'
    if ext_file.exists():
        ext_users = json.loads(ext_file.read_text())
    else:
        ext_users = [{'id': 1, 'username': 'admin', 'email': 'admin@localhost.localdomain', 'password': 'ext-initial-password'}]
    if subcmd == 'create':
        if fail_mode == 'exit_fail':
            sys.stderr.write('Simulated CLI create failure\n')
            sys.exit(1)
        if fail_mode == 'skip_prompts':
            print('User was created successfully.')
            sys.exit(0)
        username = ''
        email = ''
        password = ''
        j = 0
        while j < len(subargs):
            if subargs[j] in ('-u', '--username') and j + 1 < len(subargs):
                username = subargs[j + 1]
                j += 2
            elif subargs[j] in ('-e', '--email') and j + 1 < len(subargs):
                email = subargs[j + 1]
                j += 2
            elif subargs[j] in ('-p', '--password') and j + 1 < len(subargs):
                password = subargs[j + 1]
                j += 2
            else:
                j += 1
        if not username:
            sys.stderr.write('Invalid username\n')
            sys.exit(1)
        if not re.match(r'^[^@\s]+@[^@\s]+\.[^@\s]+$', email):
            sys.stderr.write('Provided email is invalid.\n')
            sys.exit(1)
        if not password:
            password = read_password_via_tty()
        if fail_mode == 'silent_no_user':
            print('User was created successfully.')
            sys.exit(0)
        if any(u['username'] == username for u in ext_users):
            sys.stderr.write(f'Error creating new user: user {username} already exists\n')
            sys.exit(1)
        next_id = max((int(u['id']) for u in ext_users), default=0) + 1
        ext_users.append({'id': next_id, 'username': username, 'email': email, 'password': password})
        ext_file.write_text(json.dumps(ext_users))
        print('User was created successfully.')
        sys.exit(0)
    elif subcmd == 'reset-password':
        direct = False
        password = ''
        target_user = ''
        j = 0
        while j < len(subargs):
            if subargs[j] in ('-d', '--direct'):
                direct = True
                j += 1
            elif subargs[j] in ('-p', '--password') and j + 1 < len(subargs):
                password = subargs[j + 1]
                j += 2
            elif not subargs[j].startswith('-'):
                target_user = subargs[j]
                j += 1
            else:
                j += 1
        if not direct:
            sys.stderr.write('--direct required in test\n')
            sys.exit(1)
        match = next((u for u in ext_users if u['username'] == target_user), None)
        if match is None:
            sys.stderr.write(f'Could not get user: {target_user}\n')
            sys.exit(1)
        if not password:
            password = read_password_via_tty()
        match['password'] = password
        ext_file.write_text(json.dumps(ext_users))
        print('Password updated successfully.')
        sys.exit(0)
    else:
        sys.stderr.write(f'unsupported subcommand: {subcmd}\n')
        sys.exit(1)

Path(db_path).parent.mkdir(parents=True, exist_ok=True)
conn = sqlite3.connect(db_path)
conn.execute('CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT UNIQUE NOT NULL, email TEXT NOT NULL, password TEXT NOT NULL)')
record_vikunja_owner(db_path, db_path + '-wal', db_path + '-shm')

if subcmd == 'create':
    if fail_mode == 'exit_fail':
        conn.close()
        sys.stderr.write('Simulated CLI create failure\n')
        sys.exit(1)
    if fail_mode == 'skip_prompts':
        conn.close()
        print('User was created successfully.')
        sys.exit(0)
    username = ''
    email = ''
    password = ''
    j = 0
    while j < len(subargs):
        if subargs[j] in ('-u', '--username') and j + 1 < len(subargs):
            username = subargs[j + 1]
            j += 2
        elif subargs[j] in ('-e', '--email') and j + 1 < len(subargs):
            email = subargs[j + 1]
            j += 2
        elif subargs[j] in ('-p', '--password') and j + 1 < len(subargs):
            password = subargs[j + 1]
            j += 2
        else:
            j += 1
    if not username:
        sys.stderr.write('Invalid username\n')
        conn.close()
        sys.exit(1)
    if not re.match(r'^[^@\s]+@[^@\s]+\.[^@\s]+$', email):
        sys.stderr.write('Provided email is invalid.\n')
        conn.close()
        sys.exit(1)
    if not password:
        password = read_password_via_tty()
    if fail_mode == 'silent_no_user':
        conn.commit()
        conn.close()
        print('User was created successfully.')
        sys.exit(0)
    existing = conn.execute('SELECT id FROM users WHERE username=?', (username,)).fetchone()
    if existing:
        sys.stderr.write(f'Error creating new user: user {username} already exists\n')
        conn.close()
        sys.exit(1)
    conn.execute('INSERT INTO users(username, email, password) VALUES (?, ?, ?)', (username, email, password))
    conn.commit()
    conn.close()
    print('User was created successfully.')
    if fail_mode == 'slow_exit':
        # Close the PTY (EIO on the master) well before exiting, like PAM session close.
        sys.stdout.flush()
        for fd in (0, 1, 2):
            os.close(fd)
        import time
        time.sleep(1.0)
        os._exit(0)
    sys.exit(0)
elif subcmd == 'reset-password':
    direct = False
    password = ''
    target_user = ''
    j = 0
    while j < len(subargs):
        if subargs[j] in ('-d', '--direct'):
            direct = True
            j += 1
        elif subargs[j] in ('-p', '--password') and j + 1 < len(subargs):
            password = subargs[j + 1]
            j += 2
        elif not subargs[j].startswith('-'):
            target_user = subargs[j]
            j += 1
        else:
            j += 1
    if not direct:
        sys.stderr.write('--direct required in test\n')
        conn.close()
        sys.exit(1)
    row = conn.execute('SELECT id FROM users WHERE username=?', (target_user,)).fetchone()
    if not row:
        sys.stderr.write(f'Could not get user: {target_user}\n')
        conn.close()
        sys.exit(1)
    if not password:
        password = read_password_via_tty()
    conn.execute('UPDATE users SET password=? WHERE id=?', (password, row[0]))
    conn.commit()
    conn.close()
    print('Password updated successfully.')
    sys.exit(0)
else:
    conn.close()
    sys.stderr.write(f'unsupported subcommand: {subcmd}\n')
    sys.exit(1)
'''


class VikunjaFixture:
    """Isolated temp-root fixture using real AetherFlow common.sh helpers and mocked host binaries."""

    def __init__(self):
        self.temp = tempfile.TemporaryDirectory(prefix='af-vikunja-test-', dir='/var/tmp')
        self.root = Path(self.temp.name)
        self.root.chmod(0o755)
        for rel in (
            'mock-bin', 'opt/AetherFlow/packages', 'etc/systemd/system',
            'var/log/aetherflow', 'var/lib', 'var/backups', 'var/tmp', 'usr/local/bin',
            'install', 'tmp', 'releases', 'users', 'systemd-state',
        ):
            p = self.root / rel
            p.mkdir(parents=True, exist_ok=True)
            p.chmod(0o755)
        (self.root / 'tmp').chmod(0o777)
        scratch = self.root / 'tmp/scratch'
        scratch.mkdir(parents=True, exist_ok=True)
        scratch.chmod(0o700)

        rendered_host = (
            MOCK_HOST_CMD
            .replace('__TEST_ROOT__', str(self.root))
            .replace('__REAL_PYTHON3__', sys.executable)
            .replace('__TESTS_DIR__', str(ROOT / 'tests'))
        )
        for name in (
            'apt-get', 'chown', 'stat', 'useradd', 'usermod', 'userdel', 'groupdel',
            'id', 'getent', 'dpkg', 'install', 'systemctl', 'curl', 'runuser',
            'pg_dump', 'psql', 'mysqldump', 'mysql',
        ):
            p = self.root / 'mock-bin' / name
            p.write_text(rendered_host)
            p.chmod(0o755)
        sleep_stub = self.root / 'mock-bin' / 'sleep'
        sleep_stub.write_text('#!/bin/sh\nexit 0\n')
        sleep_stub.chmod(0o755)
        (self.root / 'mock-bin' / 'python3').symlink_to(sys.executable)

        source = read_common_sh_source()
        names = re.findall(r'(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$', source)
        helpers = self.rewrite(common_functions(*(n for n in names if n != 'seed_jellyfin_master_user')))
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

        self.build_release('2.8.0', arch='linux-amd64')
        self.build_release('2.7.1', arch='linux-amd64')

    def close(self):
        self.temp.cleanup()

    def rewrite(self, text):
        prefixes = ('/usr/local', '/usr/bin', '/usr/sbin', '/usr/share', '/usr/lib',
                    '/opt', '/var', '/etc', '/srv', '/mnt', '/install', '/tmp', '/run', '/home', '/root')
        pattern = re.compile(r'(?<![\w/.-])(' + '|'.join(re.escape(p) for p in prefixes) + r')(?=/|[^\w.-]|$)')
        return pattern.sub(lambda m: str(self.root) + m.group(0), text)

    def build_release(self, version, arch='linux-amd64', flat_name=False, stub_mode=False):
        tag = f'v{version}'
        asset_name = f'vikunja-{tag}-{arch}-full.zip'
        bin_name = 'vikunja' if flat_name else f'vikunja-{tag}-{arch}'
        bin_src = (
            MOCK_VIKUNJA_BIN
            .replace('__BIN_VERSION__', version)
            .replace('__TEST_ROOT__', str(self.root))
            .replace('__STUB_MODE__', 'True' if stub_mode else 'False')
        ).encode('utf-8')
        zip_path = self.root / 'releases' / asset_name
        with zipfile.ZipFile(zip_path, 'w', compression=zipfile.ZIP_DEFLATED) as zf:
            info = zipfile.ZipInfo(bin_name)
            info.external_attr = (0o100755 << 16)
            zf.writestr(info, bin_src)
            sample_info = zipfile.ZipInfo('config.yml.sample')
            sample_info.external_attr = (0o100644 << 16)
            zf.writestr(sample_info, b'# upstream sample config\n')
            lic_info = zipfile.ZipInfo('LICENSE')
            lic_info.external_attr = (0o100644 << 16)
            zf.writestr(lic_info, b'AGPL-3.0-or-later\n')
        return zip_path

    def run(self, action='install', **env_overrides):
        if action in ('remove', 'uninstall'):
            src = (ROOT / 'packages/package/remove/removepackage-vikunja').read_text()
            script_path = self.root / 'packages/package/remove/removepackage-vikunja'
        else:
            src = (ROOT / 'packages/package/install/installpackage-vikunja').read_text()
            script_path = self.root / 'packages/package/install/installpackage-vikunja'
        script_path.parent.mkdir(parents=True, exist_ok=True)
        script_path.write_text(self.rewrite(src))
        script_path.chmod(0o755)

        env = {
            **os.environ,
            'PATH': f"{self.root / 'mock-bin'}:/usr/bin:/bin",
            'TEST_ROOT': str(self.root),
            'TEST_VERSION': '2.8.0',
            'TEST_BASE_DOMAIN': 'example.test',
            'TEST_DIGEST_MODE': 'release_json',
            'TEST_FAILURE': '',
            'TEST_VIKUNJA_FAIL_MODE': '',
            'TEST_LARGE_RELEASE_JSON': '',
            'TEST_DB_BACKUP_FAIL': '',
            'TEST_DB_RESTORE_FAIL': '',
            'TEST_MUTATE_PG_ON_START': '',
            'TEST_MUTATE_MYSQL_ON_START': '',
            'TEST_MUTATE_SHM_PATH': '',
            'TEST_PLANT_SYMLINK_SPEC': '',
            'TEST_FAIL_CHOWN_TARGET': '',
            'TEST_FAIL_CHOWN_TOUCH_FILE': '',
            'TEST_WRAP_USER_LIST': '',
            'MASTER_USER': 'admin',
            'MASTER_PASS': 'initial-master-secret-123',
            'AF_PACKAGE_ACTION': action,
            'AF_KEEP_EXISTING_SECRETS': '1' if action in ('update', 'reinstall') else '0',
            'AF_CONFIG_PASS': '',
            'AF_CONFIG_USER': '',
            'AF_ADMIN_EMAIL': '',
            'AF_APP_PORT': '8404',
            'AF_READINESS_ATTEMPTS': '5',
            'AF_JOB_SCRATCH_ROOT': str(self.root / 'tmp/scratch'),
            'TMPDIR': str(self.root / 'tmp'),
            'HOME': str(self.root / 'home'),
            'DELETE_DATA': 'false',
        }
        env.update(env_overrides)
        env = {k: v for k, v in env.items() if v is not None}
        snap_keys = {k: v for k, v in env.items() if k.startswith('TEST_') or k == 'AF_JOB_SCRATCH_ROOT'}
        (self.root / '.af-test-env.json').write_text(json.dumps(snap_keys))
        return subprocess.run(
            ['/bin/bash', str(script_path)],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=120,
        )

    def vikunja_users(self, db_rel='var/lib/vikunja/vikunja.db'):
        db = self.root / db_rel if not os.path.isabs(db_rel) else Path(db_rel)
        conn = sqlite3.connect(db)
        try:
            return {r[0]: (r[1], r[2]) for r in conn.execute('SELECT username, email, password FROM users').fetchall()}
        finally:
            conn.close()


@unittest.skipUnless(os.name == 'posix' and shutil.which('bash'), 'Requires Linux Bash')
class VikunjaInstallerTests(unittest.TestCase):
    def setUp(self):
        self.fx = VikunjaFixture()
        self.addCleanup(self.fx.close)

    def test_fresh_install_full_config_hardening_and_lock_after_readiness(self):
        res = self.fx.run('install', AF_APP_PORT='8414')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones 0..100
        self.assertIn('[PROGRESS:10]', res.stdout)
        self.assertIn('[PROGRESS:100]', res.stdout)

        # Binary, version receipt, safe CLI symlink
        binary = self.fx.root / 'opt/vikunja/vikunja'
        self.assertTrue(binary.is_file())
        self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.8.0')
        symlink = self.fx.root / 'usr/local/bin/vikunja'
        self.assertTrue(symlink.is_symlink())
        self.assertEqual(os.readlink(symlink), str(binary))

        # Config file contents & mode 0640
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        self.assertTrue(cfg.is_file())
        self.assertEqual(cfg.stat().st_mode & 0o777, 0o640)
        cfg_text = cfg.read_text()
        self.assertIn('  interface: "127.0.0.1:8414"', cfg_text)
        self.assertIn('  publicurl: "https://vikunja.example.test/"', cfg_text)
        self.assertRegex(cfg_text, r'(?m)^  secret: "[0-9a-f]{64}"$')
        self.assertIn(f'  rootpath: "{self.fx.root}/var/lib/vikunja"', cfg_text)
        self.assertIn('  enableregistration: false', cfg_text)
        self.assertIn('  type: "sqlite"', cfg_text)
        self.assertIn(f'  path: "{self.fx.root}/var/lib/vikunja/vikunja.db"', cfg_text)
        self.assertIn(f'  basepath: "{self.fx.root}/var/lib/vikunja/files"', cfg_text)
        self.assertIn('  frontendenabled: false', cfg_text)
        self.assertNotIn('0.0.0.0', cfg_text)

        # Admin seeded via PTY prompt as vikunja user, NEVER via -p flag, env, or logs
        self.assertEqual(
            self.fx.vikunja_users(),
            {'admin': ('admin@localhost.localdomain', 'initial-master-secret-123')},
        )
        self.assertEqual((self.fx.root / 'var/lib/vikunja/vikunja.db').stat().st_mode & 0o777, 0o600)
        invocations = [json.loads(l) for l in (self.fx.root / 'vikunja-invocations.jsonl').read_text().splitlines()]
        self.assertEqual(len(invocations), 1)
        self.assertTrue(invocations[0]['is_tty'])
        self.assertFalse(invocations[0]['has_seed_env'])
        self.assertEqual(invocations[0]['sensitive_keys'], [])
        self.assertEqual(invocations[0]['cwd'], str(self.fx.root / 'var/lib/vikunja'))
        self.assertNotIn('-p', invocations[0]['args'])
        self.assertNotIn('--password', invocations[0]['args'])
        self.assertNotIn('initial-master-secret-123', ' '.join(invocations[0]['args']))
        self.assertNotIn('initial-master-secret-123', res.stdout + res.stderr)
        self.assertNotIn('initial-master-secret-123', (self.fx.root / 'commands.jsonl').read_text())
        install_log = (self.fx.root / 'var/log/aetherflow/install-vikunja.log').read_text()
        self.assertNotIn('initial-master-secret-123', install_log)

        runuser_calls = [json.loads(l) for l in (self.fx.root / 'runuser-invocations.jsonl').read_text().splitlines()]
        self.assertGreaterEqual(len(runuser_calls), 1)
        self.assertTrue(all(c['user'] == 'vikunja' for c in runuser_calls))
        cli_runuser = [c for c in runuser_calls if any('vikunja' in a and a.endswith('/vikunja') for a in c['inner'])]
        self.assertEqual(len(cli_runuser), 1)
        self.assertEqual(cli_runuser[0]['cwd'], str(self.fx.root / 'var/lib/vikunja'))

        # Hardened systemd unit
        unit = self.fx.root / 'etc/systemd/system/af-vikunja.service'
        unit_text = unit.read_text()
        self.assertIn('User=vikunja', unit_text)
        self.assertIn('Group=vikunja', unit_text)
        self.assertIn('NoNewPrivileges=yes', unit_text)
        self.assertIn('ProtectSystem=strict', unit_text)
        self.assertIn('ProtectHome=true', unit_text)
        self.assertIn('PrivateTmp=yes', unit_text)
        self.assertIn(f'ReadWritePaths={self.fx.root}/var/lib/vikunja', unit_text)
        self.assertIn(
            f'ExecStart={self.fx.root}/opt/vikunja/vikunja --config {self.fx.root}/etc/vikunja/config.yml',
            unit_text,
        )

        # Readiness checked at /api/v1/info BEFORE lock written
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8414/api/v1/info' and not p['lock_existed'] for p in probes))
        self.assertTrue((self.fx.root / 'install/.vikunja.lock').exists())

    def test_large_release_json_over_140kb_does_not_hit_e2big(self):
        # Regression test for finding #1: >140 KB GitHub release JSON must NEVER be exported.
        res = self.fx.run('install', TEST_LARGE_RELEASE_JSON='1')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertNotIn('Argument list too long', res.stdout + res.stderr)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.8.0')
        self.assertTrue((self.fx.root / 'install/.vikunja.lock').exists())

    def test_child_env_is_minimal_allowlist_and_blocks_leaked_secrets(self):
        res = self.fx.run(
            'install',
            MASTER_PASS='top-secret-master-999',
            MASTER_HA1='deadbeefdeadbeefdeadbeefdeadbeef',
            AF_GITHUB_TOKEN='ghp_secret_token_should_not_leak',
            VIKUNJA_DATABASE_TYPE='mysql',
            VIKUNJA_SERVICE_SECRET='ambient-override-attempt',
            VIKUNJA_SERVICE_ENABLEREGISTRATION='true',
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        invocations = [json.loads(l) for l in (self.fx.root / 'vikunja-invocations.jsonl').read_text().splitlines()]
        self.assertEqual(len(invocations), 1)
        self.assertEqual(invocations[0]['sensitive_keys'], [])
        allowed = {'PATH', 'HOME', 'TMPDIR', 'LANG', 'LC_ALL', 'TZ'}
        self.assertTrue(set(invocations[0]['env_keys']).issubset(allowed), invocations[0]['env_keys'])
        runuser_calls = [json.loads(l) for l in (self.fx.root / 'runuser-invocations.jsonl').read_text().splitlines()]
        self.assertTrue(set(runuser_calls[0]['env_keys']).issubset(allowed), runuser_calls[0]['env_keys'])

    def test_fresh_install_without_base_domain_omits_publicurl_disables_cors_and_honors_admin_email(self):
        res = self.fx.run('install', TEST_BASE_DOMAIN='', AF_ADMIN_EMAIL='ops@custom.test')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cfg_text = (self.fx.root / 'etc/vikunja/config.yml').read_text()
        active_lines = [l.strip() for l in cfg_text.splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertFalse(any(l.startswith('publicurl:') for l in active_lines))
        self.assertIn('cors:', active_lines)
        self.assertTrue(any(l.startswith('enable: false') for l in active_lines))
        self.assertIn('interface: "127.0.0.1:8404"', active_lines)
        self.assertEqual(self.fx.vikunja_users(), {'admin': ('ops@custom.test', 'initial-master-secret-123')})

    def test_update_preserves_operator_config_secret_db_and_reconciles_interface(self):
        res1 = self.fx.run('install', TEST_VERSION='2.7.1', AF_APP_PORT='8404')
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')

        cfg = self.fx.root / 'etc/vikunja/config.yml'
        orig_cfg = cfg.read_text()
        secret_match = re.search(r'(?m)^  secret: "([0-9a-f]{64})"$', orig_cfg)
        self.assertIsNotNone(secret_match)
        orig_secret = secret_match.group(1)

        # Simulate operator edits, WAL/SHM files, and uploaded task attachments
        edited = orig_cfg.replace('  enableregistration: false\n', '  enableregistration: false\n  motd: "Operator MOTD"\n')
        cfg.write_text(edited + '\n# operator note\n')
        (self.fx.root / 'var/lib/vikunja/vikunja.db-wal').write_bytes(b'wal-v1')
        (self.fx.root / 'var/lib/vikunja/vikunja.db-shm').write_bytes(b'shm-v1')
        (self.fx.root / 'var/lib/vikunja/files/upload.bin').write_bytes(b'attachment-v1')

        res2 = self.fx.run(
            'update',
            TEST_VERSION='2.8.0',
            AF_APP_PORT='8422',
            MASTER_PASS='different-master-pass',
            AF_CONFIG_PASS='ignored-because-keep-secrets',
            AF_KEEP_EXISTING_SECRETS='1',
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.8.0')

        cfg_text = cfg.read_text()
        self.assertIn('  interface: "127.0.0.1:8422"', cfg_text)
        self.assertNotIn('127.0.0.1:8404', cfg_text)
        self.assertIn(f'  secret: "{orig_secret}"', cfg_text)
        self.assertIn('  motd: "Operator MOTD"', cfg_text)
        self.assertIn('# operator note', cfg_text)
        self.assertEqual((self.fx.root / 'var/lib/vikunja/files/upload.bin').read_bytes(), b'attachment-v1')
        self.assertEqual(
            self.fx.vikunja_users(),
            {'admin': ('admin@localhost.localdomain', 'initial-master-secret-123')},
        )

    def test_update_reconciles_managed_publicurl_and_cors_and_handles_no_trailing_newline(self):
        # 1) Fresh install without base domain -> publicurl absent, cors.enable: false
        r1 = self.fx.run('install', TEST_VERSION='2.7.1', TEST_BASE_DOMAIN='')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        self.assertIn('enable: false', cfg.read_text())

        # 2) Update once base domain resolves -> publicurl added and managed cors.enable flipped to true
        r2 = self.fx.run('update', TEST_VERSION='2.8.0', TEST_BASE_DOMAIN='alpha.test')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        cfg_text = cfg.read_text()
        self.assertIn('  publicurl: "https://vikunja.alpha.test/"', cfg_text)
        self.assertIn('  enable: true', cfg_text)

        # 3) Base domain changes -> managed publicurl reconciled to new domain
        r3 = self.fx.run('reinstall', TEST_VERSION='2.8.0', TEST_BASE_DOMAIN='beta.test')
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        cfg_text = cfg.read_text()
        self.assertIn('  publicurl: "https://vikunja.beta.test/"', cfg_text)
        self.assertNotIn('vikunja.alpha.test', cfg_text)

        # 4) Operator customizes publicurl -> preserved untouched across future updates
        custom_cfg = re.sub(
            r'(?m)^  publicurl:.*$',
            '  publicurl: "https://tasks.operator.example/"',
            cfg_text,
        )
        cfg.write_text(custom_cfg)
        r4 = self.fx.run('reinstall', TEST_VERSION='2.8.0', TEST_BASE_DOMAIN='gamma.test')
        self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
        self.assertIn('  publicurl: "https://tasks.operator.example/"', cfg.read_text())
        self.assertNotIn('vikunja.gamma.test', cfg.read_text())

        # 5) Config ending with bare `service:` and NO trailing newline inserts cleanly on new lines
        cfg.write_text(
            f'database:\n  type: "sqlite"\n  path: "{self.fx.root}/var/lib/vikunja/vikunja.db"\n'
            f'files:\n  basepath: "{self.fx.root}/var/lib/vikunja/files"\nservice:'
        )
        r5 = self.fx.run('reinstall', TEST_VERSION='2.8.0', AF_APP_PORT='8425', TEST_BASE_DOMAIN='delta.test')
        self.assertEqual(r5.returncode, 0, r5.stdout + r5.stderr)
        text5 = cfg.read_text()
        self.assertIn('service:\n  interface: "127.0.0.1:8425"\n', text5)
        self.assertIn('  publicurl: "https://vikunja.delta.test/"', text5)

    def test_reinstall_secret_rotation_policy_and_missing_user_skip(self):
        self.assertEqual(self.fx.run('install').returncode, 0)

        # AF_KEEP_EXISTING_SECRETS=true with AF_CONFIG_PASS -> must NOT rotate
        r1 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='true', AF_CONFIG_PASS='should-not-apply')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual(self.fx.vikunja_users()['admin'][1], 'initial-master-secret-123')

        # AF_KEEP_EXISTING_SECRETS=0 with EMPTY AF_CONFIG_PASS -> must NOT rotate
        r2 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='', MASTER_PASS='other-master')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(self.fx.vikunja_users()['admin'][1], 'initial-master-secret-123')

        # AF_KEEP_EXISTING_SECRETS=0 with nonempty AF_CONFIG_PASS -> MUST rotate via PTY reset-password
        r3 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='rotated-secret-456')
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertEqual(self.fx.vikunja_users()['admin'][1], 'rotated-secret-456')
        self.assertNotIn('rotated-secret-456', r3.stdout + r3.stderr)
        self.assertNotIn('rotated-secret-456', (self.fx.root / 'vikunja-invocations.jsonl').read_text())

        # AF_KEEP_EXISTING_SECRETS=0 with AF_FORCE_PASSWORD_ROTATION=1 -> MUST rotate to MASTER_PASS
        r4 = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='',
            AF_FORCE_PASSWORD_ROTATION='1',
            MASTER_PASS='forced-master-789',
        )
        self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
        self.assertEqual(self.fx.vikunja_users()['admin'][1], 'forced-master-789')
        self.assertNotIn('forced-master-789', r4.stdout + r4.stderr)

        # Finding #7: If the target user no longer exists in DB, rotation must skip with warning (not fail/rollback)
        conn = sqlite3.connect(self.fx.root / 'var/lib/vikunja/vikunja.db')
        conn.execute("UPDATE users SET username='renamed_admin' WHERE username='admin'")
        conn.commit()
        conn.close()
        r5 = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='would-fail-if-rotated',
            MASTER_USER='admin',
        )
        self.assertEqual(r5.returncode, 0, r5.stdout + r5.stderr)
        self.assertEqual(self.fx.vikunja_users()['renamed_admin'][1], 'forced-master-789')
        install_log = (self.fx.root / 'var/log/aetherflow/install-vikunja.log').read_text()
        self.assertIn('skipping password rotation', install_log)

    def test_zero_user_existing_sqlite_db_triggers_seeding(self):
        # Case A: Non-empty SQLite DB with empty users table (0 rows)
        db = self.fx.root / 'var/lib/vikunja/vikunja.db'
        db.parent.mkdir(parents=True, exist_ok=True)
        conn = sqlite3.connect(db)
        conn.execute('CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT UNIQUE NOT NULL, email TEXT NOT NULL, password TEXT NOT NULL)')
        conn.commit()
        conn.close()
        self.assertGreater(db.stat().st_size, 0)

        res = self.fx.run('install')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(
            self.fx.vikunja_users(),
            {'admin': ('admin@localhost.localdomain', 'initial-master-secret-123')},
        )
        self.assertTrue((self.fx.root / 'install/.vikunja.lock').exists())

        # Case B: Non-empty SQLite DB without a users table yet
        self.assertEqual(self.fx.run('remove', DELETE_DATA='true').returncode, 0)
        db.parent.mkdir(parents=True, exist_ok=True)
        conn2 = sqlite3.connect(db)
        conn2.execute('CREATE TABLE migrations (id TEXT PRIMARY KEY)')
        conn2.commit()
        conn2.close()
        self.assertGreater(db.stat().st_size, 0)

        res2 = self.fx.run('install')
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual(
            self.fx.vikunja_users(),
            {'admin': ('admin@localhost.localdomain', 'initial-master-secret-123')},
        )

    def test_failed_cli_seeding_rolls_back_cleanly(self):
        for mode in ('mismatch', 'skip_prompts', 'silent_no_user', 'exit_fail'):
            fx = VikunjaFixture()
            try:
                res = fx.run('install', TEST_VIKUNJA_FAIL_MODE=mode)
                self.assertNotEqual(res.returncode, 0, f'Expected failure for mode={mode}')
                self.assertFalse((fx.root / 'install/.vikunja.lock').exists(), f'Lock written for mode={mode}')
                self.assertFalse((fx.root / 'opt/vikunja').exists(), f'/opt/vikunja not rolled back for mode={mode}')
                self.assertFalse((fx.root / 'etc/vikunja/config.yml').exists(), f'config not rolled back for mode={mode}')
                self.assertFalse((fx.root / 'usr/local/bin/vikunja').exists(), f'symlink not rolled back for mode={mode}')
            finally:
                fx.close()

    def test_flat_zip_layout_non_interactive_stub_fails_and_rolls_back(self):
        # Finding #2: a stub that exits 0 without answering prompts or creating a user MUST FAIL and roll back.
        self.fx.build_release('2.8.0', arch='linux-arm64', flat_name=True, stub_mode=True)
        res = self.fx.run('install', TEST_ARCH='arm64')
        self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse((self.fx.root / 'install/.vikunja.lock').exists())
        self.assertFalse((self.fx.root / 'opt/vikunja').exists())
        self.assertFalse((self.fx.root / 'etc/vikunja/config.yml').exists())

    def test_flat_zip_layout_and_arm64_arch_succeeds(self):
        self.fx.build_release('2.8.0', arch='linux-arm64', flat_name=True, stub_mode=False)
        res = self.fx.run('install', TEST_ARCH='arm64')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.8.0')
        self.assertEqual(
            self.fx.vikunja_users(),
            {'admin': ('admin@localhost.localdomain', 'initial-master-secret-123')},
        )
        cmds = (self.fx.root / 'commands.jsonl').read_text()
        self.assertIn('vikunja-v2.8.0-linux-arm64-full.zip', cmds)

    def test_short_aetherflow_username_is_accepted(self):
        # AetherFlow allows 1-2 character usernames; Vikunja's CLI does too.
        res = self.fx.run('install', MASTER_USER='jo')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn('jo', self.fx.vikunja_users())

    def test_early_credential_validation_fails_before_download_or_mutation(self):
        bad_cases = [
            {'MASTER_USER': '12345'},                      # all digits
            {'MASTER_USER': '+123'},                       # signed positive numeric ID (item 8)
            {'MASTER_USER': '-5'},                         # signed negative numeric ID (item 8)
            {'MASTER_USER': 'bot-helper'},                 # reserved bot-*
            {'MASTER_USER': 'link-share-42'},              # reserved link-share-<digits>
            {'MASTER_USER': '-admin'},                     # leading dash
            {'MASTER_USER': 'user@nodot'},                 # @ without dotted domain
            {'MASTER_USER': '.admin'},                     # leading dot -> invalid placeholder email (item 7)
            {'MASTER_USER': 'admin.'},                     # trailing dot -> invalid placeholder email (item 7)
            {'MASTER_USER': 'ad..min'},                    # consecutive dots -> invalid placeholder email (item 7)
            {'AF_ADMIN_EMAIL': 'not-an-email'},            # invalid email
            {'AF_ADMIN_EMAIL': 'admin@localhost'},         # undotted domain
            {'AF_ADMIN_EMAIL': '.admin@example.com'},      # leading dot in local part (item 7)
            {'AF_ADMIN_EMAIL': 'admin.@example.com'},      # trailing dot in local part (item 7)
            {'AF_ADMIN_EMAIL': 'ad..min@example.com'},     # consecutive dots in local part (item 7)
            {'AF_ADMIN_EMAIL': 'admin@-example.com'},      # domain label starts with hyphen (item 7)
            {'AF_ADMIN_EMAIL': 'admin@example-.com'},      # domain label ends with hyphen (item 7)
            {'AF_ADMIN_EMAIL': 'admin@example.123'},       # TLD starts with digit (item 7)
            {'MASTER_PASS': ''},                           # empty password
            {'MASTER_PASS': ' leading-space'},             # leading whitespace
            {'MASTER_PASS': 'trailing-space '},            # trailing whitespace
            {'MASTER_PASS': 'has\x07bell'},                # control character
            {'MASTER_PASS': 'a' * 73},                     # >72 UTF-8 bytes
            {'MASTER_PASS': 'é' * 37},                     # 37 * 2 = 74 UTF-8 bytes > 72
        ]
        for overrides in bad_cases:
            fx = VikunjaFixture()
            try:
                res = fx.run('install', **overrides)
                self.assertNotEqual(res.returncode, 0, f'Expected failure for {overrides}')
                # Must fail BEFORE apt-get or curl download!
                cmds_file = fx.root / 'commands.jsonl'
                cmds = cmds_file.read_text() if cmds_file.exists() else ''
                self.assertNotIn('"apt-get"', cmds, f'apt-get ran before credential validation for {overrides}')
                self.assertNotIn('"curl"', cmds, f'curl ran before credential validation for {overrides}')
                self.assertFalse((fx.root / 'opt/vikunja').exists())
                self.assertFalse((fx.root / 'install/.vikunja.lock').exists())
            finally:
                fx.close()

    def test_checksum_mismatch_and_missing_digest_fail_before_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.7.1').returncode, 0)
        old_bin = (self.fx.root / 'opt/vikunja/vikunja').read_text()

        # Bad GitHub asset digest -> fail closed, no mutation, service remains active
        r_bad = self.fx.run('update', TEST_VERSION='2.8.0', TEST_DIGEST_MODE='bad_release_json')
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
        self.assertEqual((self.fx.root / 'opt/vikunja/vikunja').read_text(), old_bin)
        self.assertTrue((self.fx.root / 'systemd-state/af-vikunja.active').exists())

        # Missing digest + missing checksums.txt -> fail closed
        r_missing = self.fx.run('update', TEST_VERSION='2.8.0', TEST_DIGEST_MODE='missing_digest')
        self.assertNotEqual(r_missing.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')

        # Bad checksums.txt -> fail closed
        r_bad_txt = self.fx.run('update', TEST_VERSION='2.8.0', TEST_DIGEST_MODE='bad_checksums_txt')
        self.assertNotEqual(r_bad_txt.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')

        # Valid checksums.txt fallback -> succeeds
        r_ok_txt = self.fx.run('update', TEST_VERSION='2.8.0', TEST_DIGEST_MODE='checksums_txt')
        self.assertEqual(r_ok_txt.returncode, 0, r_ok_txt.stdout + r_ok_txt.stderr)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.8.0')

    def test_downgrade_refused_unless_explicitly_allowed(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.8.0').returncode, 0)
        r_deny = self.fx.run('update', TEST_VERSION='2.7.1', AF_TARGET_VERSION='2.7.1')
        self.assertNotEqual(r_deny.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.8.0')

        r_allow = self.fx.run('update', TEST_VERSION='2.7.1', AF_TARGET_VERSION='2.7.1', AF_ALLOW_DOWNGRADE='1')
        self.assertEqual(r_allow.returncode, 0, r_allow.stdout + r_allow.stderr)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')

    def test_failed_activation_rolls_back_binary_config_and_sqlite_wal_shm(self):
        # Fresh install failure leaves no lock, no binary, no config, no db
        r_fresh_fail = self.fx.run('install', TEST_FAILURE='readiness')
        self.assertNotEqual(r_fresh_fail.returncode, 0)
        self.assertFalse((self.fx.root / 'install/.vikunja.lock').exists())
        self.assertFalse((self.fx.root / 'opt/vikunja').exists())
        self.assertFalse((self.fx.root / 'etc/vikunja/config.yml').exists())
        self.assertFalse((self.fx.root / 'usr/local/bin/vikunja').exists())
        self.assertFalse((self.fx.root / 'var/lib/vikunja/vikunja.db').exists())

        # Healthy v2.7.1 install
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.7.1', AF_APP_PORT='8404').returncode, 0)
        old_bin = (self.fx.root / 'opt/vikunja/vikunja').read_text()
        old_cfg = (self.fx.root / 'etc/vikunja/config.yml').read_text()
        db_wal = self.fx.root / 'var/lib/vikunja/vikunja.db-wal'
        db_shm = self.fx.root / 'var/lib/vikunja/vikunja.db-shm'
        db_wal.write_bytes(b'vikunja-wal-before')
        db_shm.write_bytes(b'vikunja-shm-before')

        # Update to v2.8.0 with port change + password rotation that fails readiness
        r_fail = self.fx.run(
            'update',
            TEST_VERSION='2.8.0',
            AF_APP_PORT='8499',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotated-during-failed-update',
            TEST_MUTATE_SHM_PATH=str(db_shm),
            TEST_FAILURE='readiness',
        )
        self.assertNotEqual(r_fail.returncode, 0)

        # Full rollback of binary, receipt, config.yml, vikunja.db, WAL/SHM, and active service
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
        self.assertEqual((self.fx.root / 'opt/vikunja/vikunja').read_text(), old_bin)
        self.assertEqual((self.fx.root / 'etc/vikunja/config.yml').read_text(), old_cfg)
        self.assertEqual(db_wal.read_bytes(), b'vikunja-wal-before')
        self.assertTrue((self.fx.root / 'shm-mutated.marker').exists())
        self.assertTrue(db_shm.exists())
        self.assertNotEqual(db_shm.read_bytes(), b'mutated-shm-v2')
        self.assertEqual(
            self.fx.vikunja_users(),
            {'admin': ('admin@localhost.localdomain', 'initial-master-secret-123')},
        )
        self.assertTrue((self.fx.root / 'systemd-state/af-vikunja.active').exists())

    def test_custom_non_db_sqlite_path_custom_parents_and_wal_shm_rollback(self):
        # Pre-seed an operator config using a custom non-.db SQLite path and custom files dir under new parent dirs
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        cfg.parent.mkdir(parents=True, exist_ok=True)
        cfg.parent.chmod(0o750)
        custom_db = self.fx.root / 'srv/vikunja-data/db/tasks.sqlite3'
        custom_files = self.fx.root / 'srv/vikunja-data/uploads/files'
        cfg.write_text(
            'service:\n'
            '  interface: "127.0.0.1:8404"\n'
            '  secret: "' + ('b' * 64) + '"\n'
            f'  rootpath: "{self.fx.root}/var/lib/vikunja"\n'
            '  enableregistration: false\n'
            'database:\n'
            '  type: "sqlite"\n'
            f'  path: "{custom_db}"\n'
            'files:\n'
            f'  basepath: "{custom_files}"\n'
        )
        r1 = self.fx.run('install', TEST_VERSION='2.7.1')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        # Newly created custom parent dirs must NOT be 0700 root (must be traversable: 0755)
        self.assertEqual((self.fx.root / 'srv/vikunja-data').stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.fx.root / 'srv/vikunja-data/uploads').stat().st_mode & 0o777, 0o755)
        self.assertEqual(
            self.fx.vikunja_users(str(custom_db)),
            {'admin': ('admin@localhost.localdomain', 'initial-master-secret-123')},
        )

        # Create WAL/SHM siblings for the non-.db SQLite filename
        wal = Path(str(custom_db) + '-wal')
        shm = Path(str(custom_db) + '-shm')
        wal.write_bytes(b'custom-wal-v1')
        shm.write_bytes(b'custom-shm-v1')

        # Failed update with password rotation must roll back custom .sqlite3 + -wal + -shm
        r_fail = self.fx.run(
            'update',
            TEST_VERSION='2.8.0',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='failed-custom-rotation',
            TEST_MUTATE_SHM_PATH=str(shm),
            TEST_FAILURE='readiness',
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
        self.assertEqual(wal.read_bytes(), b'custom-wal-v1')
        self.assertTrue((self.fx.root / 'shm-mutated.marker').exists())
        self.assertTrue(shm.exists())
        self.assertNotEqual(shm.read_bytes(), b'mutated-shm-v2')
        self.assertEqual(
            self.fx.vikunja_users(str(custom_db)),
            {'admin': ('admin@localhost.localdomain', 'initial-master-secret-123')},
        )

    def test_symlinked_config_db_and_unsafe_config_paths_rejected(self):
        # 1) Symlinked /etc/vikunja/config.yml rejected before download/mutation
        fx1 = VikunjaFixture()
        try:
            target = fx1.root / 'tmp/decoy.yml'
            target.write_text('service:\n  interface: "127.0.0.1:8404"\n')
            cfg = fx1.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.symlink_to(target)
            res = fx1.run('install')
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx1.root / 'opt/vikunja').exists())
        finally:
            fx1.close()

        # 2) Symlinked /var/lib/vikunja/vikunja.db rejected before download/mutation
        fx2 = VikunjaFixture()
        try:
            decoy_db = fx2.root / 'tmp/decoy.db'
            decoy_db.write_bytes(b'not-a-db')
            db = fx2.root / 'var/lib/vikunja/vikunja.db'
            db.parent.mkdir(parents=True, exist_ok=True)
            db.symlink_to(decoy_db)
            res = fx2.run('install')
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx2.root / 'opt/vikunja').exists())
        finally:
            fx2.close()

        # 3) Unsafe config paths: raw '..', forbidden dirs, whitespace, and omitted rootpath+db.path anchoring to /etc/vikunja
        unsafe_templates = [
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  basepath: "{root}/var/lib/vikunja/../etc"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  basepath: "{root}/var/lib"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  basepath: "{root}/etc"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  basepath: "/"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  basepath: "{root}/var/lib/vikunja/has space"\n',
            'service:\n  interface: "127.0.0.1:8404"\ndatabase:\n  type: "sqlite"\n',
        ]
        for tmpl in unsafe_templates:
            fx = VikunjaFixture()
            try:
                bad_yaml = tmpl.format(root=fx.root)
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(bad_yaml)
                res = fx.run('update')
                self.assertNotEqual(res.returncode, 0, f'Expected refusal for config:\n{bad_yaml}')
                cmds_file = fx.root / 'commands.jsonl'
                cmds = cmds_file.read_text() if cmds_file.exists() else ''
                self.assertNotIn('"curl"', cmds)
                self.assertFalse((fx.root / 'opt/vikunja').exists())
            finally:
                fx.close()

    def test_retained_uninstall_and_delete_data_purge(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.7.1').returncode, 0)
        self.assertEqual(self.fx.run('update', TEST_VERSION='2.8.0').returncode, 0)
        (self.fx.root / 'var/lib/vikunja/operator-data.sentinel').write_text('keep-me\n')
        orig_cfg = (self.fx.root / 'etc/vikunja/config.yml').read_text()

        # Retained uninstall (default DELETE_DATA=false)
        r_ret = self.fx.run('remove', DELETE_DATA='false')
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
        self.assertFalse((self.fx.root / 'etc/systemd/system/af-vikunja.service').exists())
        self.assertFalse((self.fx.root / 'opt/vikunja').exists())
        self.assertFalse((self.fx.root / 'usr/local/bin/vikunja').exists())
        self.assertFalse((self.fx.root / 'install/.vikunja.lock').exists())
        self.assertTrue((self.fx.root / 'install/.vikunja.retained').exists())
        # Persistent data, config, and system user retained
        self.assertTrue((self.fx.root / 'var/lib/vikunja/operator-data.sentinel').exists())
        self.assertTrue((self.fx.root / 'var/lib/vikunja/vikunja.db').exists())
        self.assertTrue((self.fx.root / 'etc/vikunja/config.yml').exists())
        self.assertTrue((self.fx.root / 'users/vikunja').exists())

        # Direct DELETE_DATA=true purge from retained state (without reinstalling first)
        r_purge_from_retained = self.fx.run('remove', DELETE_DATA='true')
        self.assertEqual(r_purge_from_retained.returncode, 0, r_purge_from_retained.stdout + r_purge_from_retained.stderr)
        self.assertFalse((self.fx.root / 'opt/vikunja').exists())
        self.assertFalse(list((self.fx.root / 'opt').glob('vikunja.af-backup.*')))
        self.assertFalse((self.fx.root / 'var/lib/vikunja').exists())
        self.assertFalse((self.fx.root / 'etc/vikunja').exists())
        self.assertFalse((self.fx.root / 'users/vikunja').exists())
        self.assertFalse((self.fx.root / 'install/.vikunja.lock').exists())
        self.assertFalse((self.fx.root / 'install/.vikunja.retained').exists())

        # Re-verify retained -> reinstall -> purge flow too
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.8.0').returncode, 0)
        cfg_before = (self.fx.root / 'etc/vikunja/config.yml').read_text()
        (self.fx.root / 'var/lib/vikunja/operator-data.sentinel').write_text('keep-me-2\n')
        self.assertEqual(self.fx.run('remove', DELETE_DATA='false').returncode, 0)
        r_re = self.fx.run('install', TEST_VERSION='2.8.0')
        self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)
        self.assertTrue((self.fx.root / 'var/lib/vikunja/operator-data.sentinel').exists())
        self.assertEqual((self.fx.root / 'etc/vikunja/config.yml').read_text(), cfg_before)
        self.assertEqual(
            self.fx.vikunja_users(),
            {'admin': ('admin@localhost.localdomain', 'initial-master-secret-123')},
        )
        self.assertEqual(self.fx.run('remove', DELETE_DATA='true').returncode, 0)
        self.assertFalse((self.fx.root / 'var/lib/vikunja').exists())

        # Finding #10: removepackage-vikunja must NOT follow a symlinked /opt/vikunja to delete target's .af-version
        decoy_dir = self.fx.root / 'tmp/decoy-opt'
        decoy_dir.mkdir(parents=True, exist_ok=True)
        decoy_ver = decoy_dir / '.af-version'
        decoy_ver.write_text('keep-decoy\n')
        (self.fx.root / 'opt/vikunja').symlink_to(decoy_dir)
        self.fx.run('remove', DELETE_DATA='false')
        self.assertTrue(decoy_ver.exists(), 'Remover followed symlinked /opt/vikunja and deleted target .af-version')

    def test_unmanaged_usr_local_bin_vikunja_is_never_clobbered(self):
        unmanaged = self.fx.root / 'usr/local/bin/vikunja'
        unmanaged.write_text('#!/bin/sh\necho custom\n')
        unmanaged.chmod(0o755)

        self.assertEqual(self.fx.run('install').returncode, 0)
        self.assertFalse(unmanaged.is_symlink())
        self.assertIn('echo custom', unmanaged.read_text())

        self.assertEqual(self.fx.run('remove', DELETE_DATA='true').returncode, 0)
        self.assertTrue(unmanaged.is_file())
        self.assertIn('echo custom', unmanaged.read_text())

    def test_port_validation_and_bind_address_override_and_wildcards(self):
        for bad_port in ('80', '1023', '65536', 'notaport'):
            r = self.fx.run('install', AF_APP_PORT=bad_port)
            self.assertNotEqual(r.returncode, 0, f'Expected failure for port {bad_port}')

        r_bad_attempts = self.fx.run('install', AF_READINESS_ATTEMPTS='0')
        self.assertNotEqual(r_bad_attempts.returncode, 0)

        # Wildcard IPv4 0.0.0.0 -> readiness probes 127.0.0.1
        r_v4_wild = self.fx.run('install', AF_APP_PORT='8404', AF_BIND_ADDRESS='0.0.0.0')
        self.assertEqual(r_v4_wild.returncode, 0, r_v4_wild.stdout + r_v4_wild.stderr)
        self.assertIn('  interface: "0.0.0.0:8404"', (self.fx.root / 'etc/vikunja/config.yml').read_text())
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8404/api/v1/info' for p in probes))

        # Wildcard IPv6 :: -> readiness probes [::1]
        (self.fx.root / 'readiness-probes.jsonl').unlink()
        r_v6_wild = self.fx.run('reinstall', AF_APP_PORT='8405', AF_BIND_ADDRESS='::')
        self.assertEqual(r_v6_wild.returncode, 0, r_v6_wild.stdout + r_v6_wild.stderr)
        self.assertIn('  interface: "[::]:8405"', (self.fx.root / 'etc/vikunja/config.yml').read_text())
        probes_v6 = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://[::1]:8405/api/v1/info' for p in probes_v6))

        # Explicit ::1 -> readiness probes [::1]
        (self.fx.root / 'readiness-probes.jsonl').unlink()
        r_v6 = self.fx.run('reinstall', AF_APP_PORT='8406', AF_BIND_ADDRESS='::1')
        self.assertEqual(r_v6.returncode, 0, r_v6.stdout + r_v6.stderr)
        self.assertIn('  interface: "[::1]:8406"', (self.fx.root / 'etc/vikunja/config.yml').read_text())
        probes_v6_loop = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://[::1]:8406/api/v1/info' for p in probes_v6_loop))

    def test_operator_external_database_backup_rollback_and_refusal(self):
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        cfg.parent.mkdir(parents=True, exist_ok=True)
        cfg.write_text(
            'service:\n'
            '  interface: "127.0.0.1:8404"\n'
            '  secret: "' + ('a' * 64) + '"\n'
            f'  rootpath: "{self.fx.root}/var/lib/vikunja"\n'
            'database:\n'
            '  type: "postgres"\n'
            '  host: "127.0.0.1:5432"\n'
            '  database: "vikunja_prod"\n'
            '  user: "vikunja"\n'
            '  password: "pg-secret-value"\n'
        )
        pg_state = self.fx.root / 'pg-state.sql'
        pg_state.write_text('-- vikunja postgres v1 schema\n')

        # 1) Successful update backs up configured postgres DB, passes PGPASSWORD in env (not argv),
        #    skips local SQLite seeding, and verifies users via `vikunja user list` under runuser env -i.
        res = self.fx.run('update', TEST_VERSION='2.7.1', AF_APP_PORT='8430')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn('  interface: "127.0.0.1:8430"', cfg.read_text())
        self.assertFalse((self.fx.root / 'var/lib/vikunja/vikunja.db').exists())
        invocations = [json.loads(l) for l in (self.fx.root / 'vikunja-invocations.jsonl').read_text().splitlines()]
        self.assertEqual(len(invocations), 2)
        self.assertTrue(all(inv['args'][-2:] == ['user', 'list'] for inv in invocations))
        self.assertTrue(all(inv['sensitive_keys'] == [] for inv in invocations))
        cmds = (self.fx.root / 'commands.jsonl').read_text()
        self.assertIn('"pg_dump"', cmds)
        self.assertNotIn('pg-secret-value', cmds)
        self.assertNotIn('pg-secret-value', res.stdout + res.stderr)
        db_calls = [json.loads(l) for l in (self.fx.root / 'db-calls.jsonl').read_text().splitlines()]
        self.assertTrue(any(c['cmd'] == 'pg_dump' and c['has_pgpassword'] and c['pgpassword'] == 'pg-secret-value' for c in db_calls))
        self.assertTrue(any(c['cmd'] == 'psql' and c['has_pgpassword'] and c['pgpassword'] == 'pg-secret-value' for c in db_calls))
        for c in db_calls:
            self.assertNotIn('pg-secret-value', ' '.join(c['args']))

        # 2) Failed activation after migration rolls back the configured postgres DB via restore_configured_database
        res_fail = self.fx.run(
            'update',
            TEST_VERSION='2.8.0',
            AF_APP_PORT='8431',
            TEST_MUTATE_PG_ON_START='1',
            TEST_FAILURE='readiness',
        )
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
        self.assertTrue((self.fx.root / 'pg-restored.marker').exists())
        self.assertEqual(pg_state.read_text(), '-- vikunja postgres v1 schema\n')
        self.assertTrue((self.fx.root / 'systemd-state/af-vikunja.active').exists())

        # 3) Round 3 item 1: failure in write_lock AFTER finish_app_archive_update must STILL restore Postgres DB
        #    and restart old service (AF_ARCHIVE_DATABASE_CONFIG must not be cleared before write_lock succeeds!)
        (self.fx.root / 'pg-restored.marker').unlink(missing_ok=True)
        lock_file = self.fx.root / 'install/.vikunja.lock'
        lock_file.unlink(missing_ok=True)
        lock_file.mkdir()  # Makes write_lock fail closed after finish_app_archive_update & commit_app_versions
        res_wl_fail = self.fx.run(
            'update',
            TEST_VERSION='2.8.0',
            AF_APP_PORT='8432',
            TEST_MUTATE_PG_ON_START='1',
        )
        self.assertNotEqual(res_wl_fail.returncode, 0)
        self.assertNotIn('unbound variable', res_wl_fail.stderr)
        self.assertNotIn('incomplete_rollback', res_wl_fail.stderr)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
        self.assertTrue((self.fx.root / 'pg-restored.marker').exists())
        self.assertEqual(pg_state.read_text(), '-- vikunja postgres v1 schema\n')
        self.assertTrue((self.fx.root / 'systemd-state/af-vikunja.active').exists())
        lock_file.rmdir()
        lock_file.touch()

        # 4) Round 3 item 9 + Round 4 item 3: external DB with 0 users + silent_no_user or failing
        #    `vikunja user list` fails closed and rolls back DB
        (self.fx.root / 'pg-restored.marker').unlink(missing_ok=True)
        (self.fx.root / 'external-users.json').write_text('[]')
        res_no_users = self.fx.run(
            'update',
            TEST_VERSION='2.8.0',
            TEST_MUTATE_PG_ON_START='1',
            TEST_VIKUNJA_FAIL_MODE='silent_no_user',
        )
        self.assertNotEqual(res_no_users.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
        self.assertTrue((self.fx.root / 'pg-restored.marker').exists())
        self.assertEqual(pg_state.read_text(), '-- vikunja postgres v1 schema\n')
        (self.fx.root / 'external-users.json').unlink()

        (self.fx.root / 'pg-restored.marker').unlink(missing_ok=True)
        res_list_fail = self.fx.run(
            'update',
            TEST_VERSION='2.8.0',
            TEST_MUTATE_PG_ON_START='1',
            TEST_VIKUNJA_FAIL_MODE='list_fail',
        )
        self.assertNotEqual(res_list_fail.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
        self.assertTrue((self.fx.root / 'pg-restored.marker').exists())

        # 5) Backup failure aborts migration and rolls back
        res_bk_fail = self.fx.run('update', TEST_VERSION='2.8.0', TEST_DB_BACKUP_FAIL='pg_dump')
        self.assertNotEqual(res_bk_fail.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')

        # 6) Unsupported DB type or passwordfile refused before download/mutation
        for bad_db in (
            'database:\n  type: "oracle"\n',
            'database:\n  type: "pgsql"\n',
            'database:\n  type: "mariadb"\n',
            'database:\n  type: "sqlite3"\n',
            'database:\n  type: "postgres"\n  passwordfile: "/etc/vikunja/db.pass"\n',
            'database:\n  type: "postgres"\n  sslmode: "verify-full"\n',
        ):
            fx_bad = VikunjaFixture()
            try:
                c = fx_bad.root / 'etc/vikunja/config.yml'
                c.parent.mkdir(parents=True, exist_ok=True)
                c.write_text(
                    'service:\n  interface: "127.0.0.1:8404"\n'
                    f'  rootpath: "{fx_bad.root}/var/lib/vikunja"\n'
                    + bad_db
                )
                r = fx_bad.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for {bad_db}')
                cmds_file = fx_bad.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx_bad.close()

    def test_mysql_external_database_backup_rollback_and_env_password(self):
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        cfg.parent.mkdir(parents=True, exist_ok=True)
        cfg.write_text(
            'service:\n'
            '  interface: "127.0.0.1:8404"\n'
            '  secret: "' + ('c' * 64) + '"\n'
            f'  rootpath: "{self.fx.root}/var/lib/vikunja"\n'
            'database:\n'
            '  type: "mysql"\n'
            '  host: "127.0.0.1:3306"\n'
            '  database: "vikunja_my"\n'
            '  user: "vikunja"\n'
            '  password: "my-secret-value"\n'
        )
        my_state = self.fx.root / 'mysql-state.sql'
        my_state.write_text('-- vikunja mysql v1 schema\n')

        res = self.fx.run('update', TEST_VERSION='2.7.1', AF_APP_PORT='8433')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        db_calls = [json.loads(l) for l in (self.fx.root / 'db-calls.jsonl').read_text().splitlines()]
        self.assertTrue(any(c['cmd'] == 'mysqldump' and c['has_mysql_pwd'] and c['mysql_pwd'] == 'my-secret-value' for c in db_calls))
        for c in db_calls:
            self.assertNotIn('my-secret-value', ' '.join(c['args']))
        self.assertNotIn('my-secret-value', res.stdout + res.stderr)

        res_fail = self.fx.run(
            'update',
            TEST_VERSION='2.8.0',
            TEST_MUTATE_MYSQL_ON_START='1',
            TEST_FAILURE='readiness',
        )
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
        self.assertTrue((self.fx.root / 'mysql-restored.marker').exists())
        self.assertEqual(my_state.read_text(), '-- vikunja mysql v1 schema\n')
        db_calls2 = [json.loads(l) for l in (self.fx.root / 'db-calls.jsonl').read_text().splitlines()]
        self.assertTrue(any(c['cmd'] == 'mysql' and c['has_mysql_pwd'] and c['mysql_pwd'] == 'my-secret-value' for c in db_calls2))

    def test_files_basepath_anchoring_and_s3_files_type(self):
        # 1) Omitted service.rootpath with omitted or relative files.basepath anchors into /etc/vikunja -> refused pre-mutation
        refused_configs = [
            (
                'service:\n  interface: "127.0.0.1:8404"\n'
                'database:\n  type: "postgres"\n  host: "127.0.0.1:5432"\n  database: "vikunja"\n'
            ),
            (
                'service:\n  interface: "127.0.0.1:8404"\n'
                'database:\n  type: "sqlite"\n  path: "{root}/var/lib/vikunja/vikunja.db"\n'
            ),
            (
                'service:\n  interface: "127.0.0.1:8404"\n'
                'database:\n  type: "sqlite"\n  path: "{root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n  basepath: "uploads"\n'
            ),
            (
                'service:\n  rootpath: "{root}/var/lib/vikunja"\n'
                'files:\n  type: "gcs"\n'
            ),
        ]
        for tmpl in refused_configs:
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(tmpl.format(root=fx.root))
                res = fx.run('update')
                self.assertNotEqual(res.returncode, 0, f'Expected refusal for:\n{tmpl}')
                cmds_file = fx.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx.close()

        # 2) Relative files.basepath anchored against explicit service.rootpath succeeds
        fx_rel = VikunjaFixture()
        try:
            cfg = fx_rel.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('d' * 64) + '"\n'
                f'  rootpath: "{fx_rel.root}/var/lib/vikunja"\n'
                'database:\n'
                '  type: "sqlite"\n'
                'files:\n'
                '  basepath: "attachments"\n'
            )
            res = fx_rel.run('install')
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((fx_rel.root / 'var/lib/vikunja/attachments').is_dir())
        finally:
            fx_rel.close()

        # 3) files.type: s3 skips local files.basepath handling even when service.rootpath is omitted
        fx_s3 = VikunjaFixture()
        try:
            cfg = fx_s3.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('e' * 64) + '"\n'
                'database:\n'
                '  type: "postgres"\n'
                '  host: "127.0.0.1:5432"\n'
                '  database: "vikunja_s3"\n'
                '  user: "vikunja"\n'
                '  password: "pw"\n'
                'files:\n'
                '  type: "s3"\n'
                '  s3:\n'
                '    bucket: "vikunja-bucket"\n'
            )
            res = fx_s3.run('update')
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((fx_s3.root / 'var/lib/vikunja/files').exists())
            unit_text = (fx_s3.root / 'etc/systemd/system/af-vikunja.service').read_text()
            self.assertIn(f'ReadWritePaths={fx_s3.root}/var/lib/vikunja\n', unit_text)
        finally:
            fx_s3.close()

    def test_wal_sqlite_db_without_shm_does_not_mutate_live_dir(self):
        # Round 3 item 3 + Round 4 item 1: real PRAGMA journal_mode=WAL DB whose user row is ONLY in -wal
        # and with NO -shm file.
        db = self.fx.root / 'var/lib/vikunja/vikunja.db'
        db.parent.mkdir(parents=True, exist_ok=True)
        conn = sqlite3.connect(db)
        conn.execute('PRAGMA journal_mode=WAL')
        conn.execute('PRAGMA wal_autocheckpoint=0')
        conn.execute('CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT UNIQUE NOT NULL, email TEXT NOT NULL, password TEXT NOT NULL)')
        conn.commit()
        conn.execute("INSERT INTO users(username, email, password) VALUES ('waladmin', 'waladmin@example.test', 'wal-pass')")
        conn.commit()
        # Copy the live -wal before closing (closing cleanly checkpoints & deletes -wal)
        wal_path = Path(str(db) + '-wal')
        shm_path = Path(str(db) + '-shm')
        self.assertTrue(wal_path.is_file() and wal_path.stat().st_size > 0)
        wal_bytes = wal_path.read_bytes()
        db_bytes = db.read_bytes()
        conn.close()
        # Restore exact uncheckpointed DB + -wal WITHOUT -shm
        db.write_bytes(db_bytes)
        wal_path.write_bytes(wal_bytes)
        shm_path.unlink(missing_ok=True)
        self.assertFalse(shm_path.exists())

        # 1) Pre-flight when vikunja user does NOT exist yet: uses private copy under AF_JOB_SCRATCH_ROOT
        #    (never /tmp), copies db + -wal only (never -shm), and creates NO -shm in live dir!
        tmp_before = set(Path('/tmp').glob('af-vikunja-dbstat-*'))
        r_pre = self.fx.run('install', TEST_DIGEST_MODE='bad_release_json')
        self.assertNotEqual(r_pre.returncode, 0)
        self.assertFalse(shm_path.exists(), 'vikunja_sqlite_user_stats created -shm in live dir as root!')
        self.assertEqual(set(Path('/tmp').glob('af-vikunja-dbstat-*')), tmp_before)
        self.assertFalse(list((self.fx.root / 'tmp').glob('af-vikunja-dbstat-*')))

        # 2) Full install: pre-flight detects waladmin from -wal (private copy under scratch, no root -shm);
        #    post-readiness queries live DB directly as user vikunja via runuser (never as root!).
        r_ok = self.fx.run('install', AF_JOB_SCRATCH_ROOT=None)
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertEqual(set(Path('/tmp').glob('af-vikunja-dbstat-*')), tmp_before)
        self.assertFalse(list((self.fx.root / 'tmp').glob('af-vikunja-dbstat-*')))
        self.assertFalse((self.fx.root / 'vikunja-invocations.jsonl').exists())
        runuser_calls = [json.loads(l) for l in (self.fx.root / 'runuser-invocations.jsonl').read_text().splitlines()]
        py_live_calls = [c for c in runuser_calls if 'python3' in c['inner']]
        self.assertGreaterEqual(len(py_live_calls), 1, 'Expected post-readiness live DB query via runuser -u vikunja')
        self.assertTrue(all(c['user'] == 'vikunja' for c in py_live_calls))
        if shm_path.exists():
            ownership = json.loads((self.fx.root / 'ownership.json').read_text())
            self.assertEqual(
                ownership.get(str(shm_path)),
                ['vikunja', 'vikunja'],
                f'-shm in live dir must be owned by vikunja, not root: {ownership.get(str(shm_path))}',
            )
        self.assertEqual(
            self.fx.vikunja_users(),
            {'waladmin': ('waladmin@example.test', 'wal-pass')},
        )

        # 3) Update on WAL-mode DB while vikunja user exists and owns DB, with a brief SQLITE_BUSY lock:
        #    live query as vikunja retries SQLITE_BUSY and succeeds without copying to /tmp.
        db.write_bytes(db_bytes)
        wal_path.write_bytes(wal_bytes)
        shm_path.unlink(missing_ok=True)
        import threading, time
        lock_ready = threading.Event()
        def hold_brief_lock():
            lc = sqlite3.connect(db)
            lc.execute('BEGIN EXCLUSIVE')
            lock_ready.set()
            time.sleep(0.5)
            lc.rollback()
            lc.close()
        t = threading.Thread(target=hold_brief_lock)
        t.start()
        lock_ready.wait(timeout=5)
        try:
            r_upd = self.fx.run('update', TEST_VERSION='2.8.0')
        finally:
            t.join(timeout=10)
        self.assertEqual(r_upd.returncode, 0, r_upd.stdout + r_upd.stderr)
        self.assertEqual(set(Path('/tmp').glob('af-vikunja-dbstat-*')), tmp_before)
        self.assertFalse(list((self.fx.root / 'tmp').glob('af-vikunja-dbstat-*')))
        self.assertEqual(
            self.fx.vikunja_users(),
            {'waladmin': ('waladmin@example.test', 'wal-pass')},
        )

        # 4) Round 5 N4: while af-vikunja is active and user vikunja exists, vikunja_sqlite_user_stats
        #    MUST use runuser -u vikunja and fail closed if the DB is unreadable by vikunja (never
        #    falling back to opening a live DB as root).
        ownership_file = self.fx.root / 'ownership.json'
        own = json.loads(ownership_file.read_text()) if ownership_file.exists() else {}
        own[str(db)] = ['root', 'root']
        ownership_file.write_text(json.dumps(own))
        db.chmod(0o600)
        (self.fx.root / 'systemd-state/af-vikunja.active').touch()
        r_live_denied = self.fx.run('update', TEST_VERSION='2.8.0')
        self.assertNotEqual(r_live_denied.returncode, 0, 'Expected fail-closed when active service DB is unreadable by vikunja')
        self.assertIn('Failed to inspect live Vikunja SQLite database', r_live_denied.stdout + r_live_denied.stderr)

    def test_external_db_yaml_parsing_strictness_and_mysql_socket_refusal(self):
        # Round 3 item 4: refuse nested .file / flow mappings / MySQL unix sockets / bad quotes pre-mutation
        bad_yaml_cases = [
            'database:\n  type: postgres\n  password: {file: /etc/vikunja/db.pass}\n',
            'database:\n  type: postgres\n  password:\n    file: /etc/vikunja/db.pass\n',
            'database:\n  type: postgres\n  password.file: /etc/vikunja/db.pass\n',
            'database: {type: postgres, database: vikunja}\n',
            'database:\n  type: mysql\n  host: "/var/run/mysqld/mysqld.sock"\n  database: vikunja\n',
            'database:\n  type: postgres\n  password: "unterminated\n',
            "database:\n  type: postgres\n  password: 'unterminated\n",
            'database:\n  type: postgres\n  password: |-\n    multiline\n',
        ]
        for snippet in bad_yaml_cases:
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(
                    f'service:\n  rootpath: "{fx.root}/var/lib/vikunja"\n' + snippet
                )
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for:\n{snippet}')
                cmds_file = fx.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx.close()

        # Correctly parsed YAML quoting/comments reach PGPASSWORD intact via env (not argv)
        good_pw_cases = [
            ('pg#secret#1 # inline comment', 'pg#secret#1'),
            ("'pg''sec#ret' # comment", "pg'sec#ret"),
            (r'"pg\"sec\\ret" # comment', 'pg"sec\\ret'),
        ]
        for yaml_val, expected_pw in good_pw_cases:
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(
                    'service:\n'
                    '  interface: "127.0.0.1:8404"\n'
                    '  secret: "' + ('f' * 64) + '"\n'
                    f'  rootpath: "{fx.root}/var/lib/vikunja"\n'
                    'database:\n'
                    '  type: "postgres"\n'
                    '  host: "127.0.0.1:5432"\n'
                    '  database: "vikunja_q"\n'
                    '  user: "vikunja"\n'
                    f'  password: {yaml_val}\n'
                )
                r = fx.run('update')
                self.assertEqual(r.returncode, 0, f'Failed for {yaml_val}: {r.stdout}\n{r.stderr}')
                db_calls = [json.loads(l) for l in (fx.root / 'db-calls.jsonl').read_text().splitlines()]
                self.assertTrue(
                    any(c['cmd'] == 'pg_dump' and c['pgpassword'] == expected_pw for c in db_calls),
                    f'Expected PGPASSWORD={expected_pw!r}, got {db_calls}',
                )
                self.assertTrue(
                    any(c['cmd'] == 'psql' and c['pgpassword'] == expected_pw for c in db_calls),
                    f'Expected PGPASSWORD={expected_pw!r} in psql, got {db_calls}',
                )
            finally:
                fx.close()

    def test_forbidden_custom_dirs_no_recursive_chown_outside_state_and_rootpath_symlink(self):
        # Round 3 item 5: forbidden paths including /home/*, /var/log, /var/www, /mnt, /media, /var/lib/<other>
        forbidden_paths = [
            '{root}/home/alice/vikunja',
            '{root}/var/log/vikunja',
            '{root}/var/www/vikunja',
            '{root}/mnt',
            '/media',
            '{root}/var/lib/otherapp',
        ]
        for path_tmpl in forbidden_paths:
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(
                    f'service:\n  rootpath: "{fx.root}/var/lib/vikunja"\n'
                    f'files:\n  basepath: "{path_tmpl.format(root=fx.root)}"\n'
                )
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for {path_tmpl}')
                cmds_file = fx.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx.close()

        # Non-empty custom dir outside /var/lib/vikunja owned by root is refused pre-mutation
        fx_ne = VikunjaFixture()
        try:
            foreign_dir = fx_ne.root / 'srv/shared-foreign'
            foreign_dir.mkdir(parents=True, exist_ok=True)
            (foreign_dir / 'existing.txt').write_text('not-vikunja')
            cfg = fx_ne.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                f'service:\n  rootpath: "{fx_ne.root}/var/lib/vikunja"\n'
                f'files:\n  basepath: "{foreign_dir}"\n'
            )
            r = fx_ne.run('update')
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("not owned by user 'vikunja'", r.stdout + r.stderr)
            cmds_file = fx_ne.root / 'commands.jsonl'
            self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
        finally:
            fx_ne.close()

        # Symlinked custom service.rootpath and symlinked ancestor of service.rootpath are refused pre-mutation
        for sym_case in ('leaf', 'ancestor'):
            fx_sym = VikunjaFixture()
            try:
                target = fx_sym.root / 'srv/real-target'
                target.mkdir(parents=True, exist_ok=True)
                if sym_case == 'leaf':
                    rp = fx_sym.root / 'srv/link-rootpath'
                    rp.symlink_to(target)
                else:
                    anc = fx_sym.root / 'srv/link-anc'
                    anc.symlink_to(target)
                    rp = anc / 'nested'
                cfg = fx_sym.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(
                    f'service:\n  rootpath: "{rp}"\n'
                    f'database:\n  type: "sqlite"\n  path: "{fx_sym.root}/var/lib/vikunja/vikunja.db"\n'
                    f'files:\n  basepath: "{fx_sym.root}/var/lib/vikunja/files"\n'
                )
                r = fx_sym.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for {sym_case} symlink rootpath')
                cmds_file = fx_sym.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx_sym.close()

        # Custom dir outside /var/lib/vikunja must NEVER receive recursive chown (-R)
        fx_ok = VikunjaFixture()
        try:
            custom_files = fx_ok.root / 'srv/vikunja-uploads'
            cfg = fx_ok.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n  interface: "127.0.0.1:8404"\n  secret: "' + ('a' * 64) + '"\n'
                f'  rootpath: "{fx_ok.root}/var/lib/vikunja"\n'
                f'files:\n  basepath: "{custom_files}"\n'
            )
            r = fx_ok.run('install')
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            cmds = [json.loads(l) for l in (fx_ok.root / 'commands.jsonl').read_text().splitlines()]
            for c in cmds:
                if c['cmd'] == 'chown' and any('R' in a for a in c['args'] if a.startswith('-')):
                    for arg in c['args']:
                        if arg.startswith('/'):
                            self.assertTrue(
                                arg.startswith(str(fx_ok.root / 'var/lib/vikunja'))
                                or arg.startswith(str(fx_ok.root / 'opt/vikunja')),
                                f'Unexpected recursive chown outside /var/lib/vikunja: {c}',
                            )
        finally:
            fx_ok.close()

    def test_cli_closing_pty_before_exit_is_not_killed(self):
        # EIO on the PTY master arrives when the child closes stdio, before it exits.
        res = self.fx.run('install', TEST_VIKUNJA_FAIL_MODE='slow_exit')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((self.fx.root / 'install/.vikunja.lock').exists())
        self.assertIn('admin', self.fx.vikunja_users())

    def test_pty_timeout_kills_process_group_and_rolls_back(self):
        # Round 3 item 6: PTY timeout must SIGKILL entire process group (including grandchild) and roll back
        res = self.fx.run('install', TEST_VIKUNJA_FAIL_MODE='hang', AF_VIKUNJA_PTY_TIMEOUT='1')
        self.assertNotEqual(res.returncode, 0)
        self.assertFalse((self.fx.root / 'install/.vikunja.lock').exists())
        self.assertFalse((self.fx.root / 'opt/vikunja').exists())
        pid_file = self.fx.root / 'hang-grandchild.pid'
        self.assertTrue(pid_file.exists(), 'Mock hang handler did not spawn grandchild')
        gc_pid = int(pid_file.read_text().strip())
        # Grandchild must be dead (os.killpg killed the whole session/process group)
        with self.assertRaises(ProcessLookupError):
            os.kill(gc_pid, 0)

    def test_document_marker_bom_and_empty_inline_sections_are_accepted(self):
        # Valid YAML forms that viper/yaml.v3 accept must not be refused by the strict parser,
        # and the reconciler must preserve valid YAML with a single top-level service: key,
        # reconciled interface, stripped BOM, and nothing appended after an indent-0 "...".
        body = (
            'service:\n'
            '  interface: "127.0.0.1:8404"\n'
            '  secret: "' + ('a' * 64) + '"\n'
            '  rootpath: "{root}/var/lib/vikunja"\n'
            'mailer: {}\n'
        )
        for prefix in (
            '---\n',
            '---   # multi-space marker comment\n',
            '---\t\t# tab marker comment\n',
            '\ufeff',
            '\ufeff---\n',
            '\ufeff---  # bom and marker\n',
        ):
            with self.subTest(prefix=repr(prefix)):
                fx = VikunjaFixture()
                try:
                    cfg = fx.root / 'etc/vikunja/config.yml'
                    cfg.parent.mkdir(parents=True, exist_ok=True)
                    cfg.write_text(prefix + body.replace('{root}', str(fx.root)), encoding='utf-8')
                    res = fx.run('install', MASTER_USER='admin', AF_APP_PORT='8444')
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    updated = cfg.read_text(encoding='utf-8')
                    self.assertFalse(updated.startswith('\ufeff'), f'BOM was not stripped for prefix={prefix!r}')
                    self.assertEqual(
                        len(re.findall(r'(?m)^service\s*:', updated)),
                        1,
                        f'Expected exactly 1 top-level service: key for prefix={prefix!r}:\n{updated}',
                    )
                    self.assertIn('  interface: "127.0.0.1:8444"', updated)
                finally:
                    fx.close()

        # Empty-inline service headers ({}, ~, null in any case, optional trailing comment)
        # must be rewritten in place to "service:" (keeping trailing comment), never duplicated.
        for svc_hdr, expected_comment in (
            ('service: {}', ''),
            ('service: { }  # keep-brace-comment', '  # keep-brace-comment'),
            ('service: ~', ''),
            ('service: null', ''),
            ('service: Null', ''),
            ('service: NULL  # keep-null-comment', '  # keep-null-comment'),
            ('service: nUlL', ''),
        ):
            with self.subTest(service_header=svc_hdr):
                fx = VikunjaFixture()
                try:
                    cfg = fx.root / 'etc/vikunja/config.yml'
                    cfg.parent.mkdir(parents=True, exist_ok=True)
                    cfg.write_text(
                        f'{svc_hdr}\n'
                        'database:\n'
                        '  type: "sqlite"\n'
                        f'  path: "{fx.root}/var/lib/vikunja/vikunja.db"\n'
                        'files:\n'
                        f'  basepath: "{fx.root}/var/lib/vikunja/files"\n',
                        encoding='utf-8',
                    )
                    res = fx.run('install', MASTER_USER='admin', AF_APP_PORT='8445')
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    updated = cfg.read_text(encoding='utf-8')
                    self.assertEqual(
                        len(re.findall(r'(?m)^service\s*:', updated)),
                        1,
                        f'Expected exactly 1 top-level service: key for {svc_hdr!r}:\n{updated}',
                    )
                    self.assertIn(f'service:{expected_comment}\n', updated)
                    self.assertIn('  interface: "127.0.0.1:8445"\n', updated)
                finally:
                    fx.close()

        # Files ending with indent-0 "..." must keep reconciled/inserted service: BEFORE "..."
        # with nothing appended after "...".
        doc_end_cases = [
            (
                'no_service_section',
                'database:\n'
                '  type: "sqlite"\n'
                '  path: "{root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n'
                '  basepath: "{root}/var/lib/vikunja/files"\n'
                '...\n',
            ),
            (
                'empty_inline_service_before_doc_end',
                'database:\n'
                '  type: "sqlite"\n'
                '  path: "{root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n'
                '  basepath: "{root}/var/lib/vikunja/files"\n'
                'service: {}  # empty-before-end\n'
                '...\n',
            ),
            (
                'bom_service_before_doc_end',
                '\ufeffservice:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  rootpath: "{root}/var/lib/vikunja"\n'
                '...\n',
            ),
        ]
        for label, tmpl in doc_end_cases:
            with self.subTest(doc_end=label):
                fx = VikunjaFixture()
                try:
                    cfg = fx.root / 'etc/vikunja/config.yml'
                    cfg.parent.mkdir(parents=True, exist_ok=True)
                    cfg.write_text(tmpl.replace('{root}', str(fx.root)), encoding='utf-8')
                    res = fx.run('install', MASTER_USER='admin', AF_APP_PORT='8446')
                    self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                    updated = cfg.read_text(encoding='utf-8')
                    self.assertFalse(updated.startswith('\ufeff'))
                    self.assertEqual(
                        len(re.findall(r'(?m)^service\s*:', updated)),
                        1,
                        f'Expected exactly 1 top-level service: key for {label}:\n{updated}',
                    )
                    before_end, sep, after_end = updated.partition('\n...')
                    self.assertEqual(sep, '\n...', f'Missing doc-end marker for {label}:\n{updated}')
                    self.assertIn('  interface: "127.0.0.1:8446"', before_end)
                    self.assertEqual(after_end.strip(), '', f'Unexpected content after "..." for {label}:\n{updated}')
                finally:
                    fx.close()

        # Multiple YAML documents remain refused pre-mutation.
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        cfg.parent.mkdir(parents=True, exist_ok=True)
        cfg.write_text('---\n' + body.replace('{root}', str(self.fx.root)) + '---\nservice:\n  interface: "0.0.0.0:1"\n')
        res = self.fx.run('update', MASTER_USER='admin')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn('Multiple YAML documents', res.stdout + res.stderr)

    def test_pty_success_and_mismatch_detection_with_banner_substring_passwords(self):
        # Round 5 item 2: passwords matching substrings of CLI success/mismatch banners must
        # still be redacted in logs while detection uses an unredacted in-memory buffer.
        r_create = self.fx.run('install', MASTER_USER='admin', MASTER_PASS='created')
        self.assertEqual(r_create.returncode, 0, r_create.stdout + r_create.stderr)
        self.assertEqual(self.fx.vikunja_users()['admin'][1], 'created')
        install_log = (self.fx.root / 'var/log/aetherflow/install-vikunja.log').read_text()
        self.assertIn('User was [REDACTED] successfully.', install_log)

        r_reset_pw = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='Password',
        )
        self.assertEqual(r_reset_pw.returncode, 0, r_reset_pw.stdout + r_reset_pw.stderr)
        self.assertEqual(self.fx.vikunja_users()['admin'][1], 'Password')
        install_log2 = (self.fx.root / 'var/log/aetherflow/install-vikunja.log').read_text()
        self.assertIn('[REDACTED] updated successfully.', install_log2)

        r_reset_upd = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='updated',
        )
        self.assertEqual(r_reset_upd.returncode, 0, r_reset_upd.stdout + r_reset_upd.stderr)
        self.assertEqual(self.fx.vikunja_users()['admin'][1], 'updated')
        install_log3 = (self.fx.root / 'var/log/aetherflow/install-vikunja.log').read_text()
        self.assertIn('Password [REDACTED] successfully.', install_log3)

        # Mismatch banner must still be caught even when the password is a substring of it.
        fx_mm = VikunjaFixture()
        try:
            r_mm = fx_mm.run('install', MASTER_PASS='match', TEST_VIKUNJA_FAIL_MODE='mismatch')
            self.assertNotEqual(r_mm.returncode, 0)
            self.assertFalse((fx_mm.root / 'install/.vikunja.lock').exists())
            self.assertFalse((fx_mm.root / 'opt/vikunja').exists())
        finally:
            fx_mm.close()

        # Upstream continues after a mismatch and still prints the success banner: the
        # mismatch line alone must fail the install and roll back.
        fx_mms = VikunjaFixture()
        try:
            r_mms = fx_mms.run('install', MASTER_PASS='match', TEST_VIKUNJA_FAIL_MODE='mismatch_then_success')
            self.assertNotEqual(r_mms.returncode, 0, r_mms.stdout + r_mms.stderr)
            self.assertFalse((fx_mms.root / 'install/.vikunja.lock').exists())
            self.assertFalse((fx_mms.root / 'opt/vikunja').exists())
        finally:
            fx_mms.close()

    def test_tmp_work_cleaned_when_stage_app_archive_fails_after_trap_swap(self):
        # Round 5 item 4: force a set -e failure inside stage_app_archive AFTER it replaces
        # the EXIT trap (mv -T into release/prepared) and verify no vikunja-work-* leaks.
        real_mv = shutil.which('mv', path='/usr/bin:/bin')
        self.assertIsNotNone(real_mv)
        mock_mv = self.fx.root / 'mock-bin/mv'
        mock_mv.write_text(
            '#!/usr/bin/python3\n'
            'import os, sys\n'
            'args = sys.argv[1:]\n'
            'if "-T" in args and any(a.endswith("/release/prepared") for a in args):\n'
            '    sys.stderr.write("mock mv: simulated stage_app_archive post-trap-swap failure\\n")\n'
            '    sys.exit(1)\n'
            f'os.execv({real_mv!r}, [{real_mv!r}, *args])\n'
        )
        mock_mv.chmod(0o755)

        res = self.fx.run('install')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn('simulated stage_app_archive post-trap-swap failure', res.stderr)
        self.assertFalse(
            list((self.fx.root / 'tmp/scratch').glob('vikunja-work-*')),
            'TMP_WORK leaked after post-trap-swap failure inside stage_app_archive',
        )
        self.assertFalse((self.fx.root / 'install/.vikunja.lock').exists())

    def test_mailer_enabled_refuses_placeholder_email_seeding(self):
        # Round 3 item 10: mailer.enabled: true without real AF_ADMIN_EMAIL/email username -> refused pre-mutation
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        cfg.parent.mkdir(parents=True, exist_ok=True)
        cfg.write_text(
            'service:\n'
            '  interface: "127.0.0.1:8404"\n'
            '  secret: "' + ('a' * 64) + '"\n'
            f'  rootpath: "{self.fx.root}/var/lib/vikunja"\n'
            'mailer:\n'
            '  enabled: true\n'
        )
        r_refuse = self.fx.run('install', MASTER_USER='admin', AF_ADMIN_EMAIL='')
        self.assertNotEqual(r_refuse.returncode, 0)
        cmds_file = self.fx.root / 'commands.jsonl'
        self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')

        # With explicit AF_ADMIN_EMAIL -> seeding succeeds
        r_ok = self.fx.run('install', MASTER_USER='admin', AF_ADMIN_EMAIL='ops@real.example')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertEqual(self.fx.vikunja_users()['admin'][0], 'ops@real.example')

        # Subsequent update on existing DB (users already present) succeeds even without AF_ADMIN_EMAIL
        r_upd = self.fx.run('update', MASTER_USER='admin', AF_ADMIN_EMAIL='')
        self.assertEqual(r_upd.returncode, 0, r_upd.stdout + r_upd.stderr)

    def test_empty_and_comment_only_config_regenerated_and_memory_db_rejected(self):
        # Round 3 item 11 + Round 5 item 6: 0-byte, comment-only, BOM-only, and BOM+comment config.yml regenerated cleanly
        for content in ('', '# comment only\n   \n# another comment\n', '\ufeff', '\ufeff# bom comment only\n   \n'):
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(content, encoding='utf-8')
                r = fx.run('install')
                self.assertEqual(r.returncode, 0, f'Failed for empty/comment config {content!r}: {r.stdout}\n{r.stderr}')
                cfg_text = cfg.read_text(encoding='utf-8')
                self.assertFalse(cfg_text.startswith('\ufeff'))
                self.assertRegex(cfg_text, r'(?m)^  secret: "[0-9a-f]{64}"$')
                self.assertIn(f'  rootpath: "{fx.root}/var/lib/vikunja"', cfg_text)
            finally:
                fx.close()

        # database.path "memory" / ":memory:" rejected pre-mutation
        for mem_val in ('memory', ':memory:', 'file::memory:?cache=shared'):
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(
                    f'service:\n  rootpath: "{fx.root}/var/lib/vikunja"\n'
                    f'database:\n  type: "sqlite"\n  path: "{mem_val}"\n'
                )
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for database.path={mem_val}')
                cmds_file = fx.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx.close()

    def test_nits_specifiers_preexported_release_json_readiness_dedupe_private_scratch_and_cors(self):
        # 1) Systemd % specifier and quotes in configured paths refused pre-mutation
        # A leading '//' survives posixpath.normpath and would skip the single-slash refusal prefixes.
        for bad_path in ('{root}/var/lib/vikunja/%h', '{root}/var/lib/vikunja/dir\'q', '/{root}/var/lib/vikunja/files'):
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(
                    f'service:\n  rootpath: "{fx.root}/var/lib/vikunja"\n'
                    f'files:\n  basepath: "{bad_path.format(root=fx.root)}"\n'
                )
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for path {bad_path}')
            finally:
                fx.close()

        # 2) Pre-exported RELEASE_JSON in caller env + >140 KB payload + unset AF_JOB_SCRATCH_ROOT + AF_EMIT_READINESS_RECORD=1
        res = self.fx.run(
            'install',
            TEST_LARGE_RELEASE_JSON='1',
            RELEASE_JSON='pre-exported-by-caller',
            AF_JOB_SCRATCH_ROOT=None,
            AF_EMIT_READINESS_RECORD='1',
            TEST_BASE_DOMAIN='',
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        # Exactly one __AF_READINESS_PROBE__ record emitted (deduped)
        probe_lines = [l for l in res.stderr.splitlines() if '__AF_READINESS_PROBE__=' in l]
        self.assertEqual(len(probe_lines), 1, f'Expected exactly 1 readiness record, got: {probe_lines}')
        # Downloaded into private 0700 vikunja-work-* subdir, NOT bare /var/tmp
        dl_targets = [json.loads(l) for l in (self.fx.root / 'download-targets.jsonl').read_text().splitlines()]
        self.assertEqual(len(dl_targets), 1)
        self.assertIn('/vikunja-work-', dl_targets[0]['parent'])
        self.assertEqual(dl_targets[0]['parent_mode'], '0o700')
        # Private work dir cleaned up
        self.assertFalse(list((self.fx.root / 'var/tmp').glob('vikunja-work-*')))

        # 3) Operator explicit cors.enable: false (without # aetherflow-managed) must NOT be flipped to true
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        cfg.write_text(cfg.read_text().replace('enable: false  # aetherflow-managed', 'enable: false'))
        res2 = self.fx.run('update', TEST_BASE_DOMAIN='domain.example')
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        cfg_text2 = cfg.read_text()
        self.assertIn('  publicurl: "https://vikunja.domain.example/"', cfg_text2)
        self.assertIn('  enable: false\n', cfg_text2)
        self.assertNotIn('  enable: true', cfg_text2)

    def test_round4_config_parser_strictness(self):
        # 2(a): non-plain top-level lines (quoted keys, flow/JSON style) refused pre-mutation
        # 2(b): nested file: mappings and dotted .file keys under service/files/mailer refused pre-mutation
        # 2(d): files.type case-sensitivity (S3, Local, LOCAL refused pre-mutation)
        refused_snippets = [
            '"database":\n  type: "postgres"\n',
            "'database':\n  type: 'postgres'\n",
            '{"database": {"type": "postgres"}}\n',
            'service.rootpath: "{root}/var/lib/vikunja"\n',
            'files.type: "s3"\n',
            'mailer.enabled: true\n',
            'service:\n  rootpath:\n    file: "/etc/vikunja/rp"\n',
            'service:\n  rootpath.file: "/etc/vikunja/rp"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\n  interface:\n    file: "/etc/vikunja/iface"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\n  interface.file: "/etc/vikunja/iface"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\n  interface: {file: "/etc/vikunja/iface"}\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\n  publicurl:\n    file: "/etc/vikunja/pub"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\n  publicurl.file: "/etc/vikunja/pub"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\n  publicurl: {file: "/etc/vikunja/pub"}\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  basepath:\n    file: "/etc/vikunja/fp"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  basepath.file: "/etc/vikunja/fp"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  type:\n    file: "/etc/vikunja/ft"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  type.file: "/etc/vikunja/ft"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nmailer:\n  enabled:\n    file: "/etc/vikunja/me"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nmailer:\n  enabled.file: "/etc/vikunja/me"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  type: "S3"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  type: "Local"\n',
            'service:\n  rootpath: "{root}/var/lib/vikunja"\nfiles:\n  type: "LOCAL"\n',
            # 2(c): unquoted ~ / null for service.rootpath maps to "" -> anchors into /etc/vikunja -> refused
            'service:\n  rootpath: ~\ndatabase:\n  type: sqlite\n',
            'service:\n  rootpath: NULL\ndatabase:\n  type: sqlite\n',
        ]
        for tmpl in refused_snippets:
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(tmpl.replace('{root}', str(fx.root)))
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for:\n{tmpl}')
                cmds_file = fx.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx.close()

        # 2(c): unquoted ~ / null maps to "" for optional defaults (database.path, files.type, mailer.enabled)
        # and unparsed nested file: keys (e.g. mailer.password.file) remain allowed
        fx_null = VikunjaFixture()
        try:
            cfg = fx_null.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('a' * 64) + '"\n'
                f'  rootpath: "{fx_null.root}/var/lib/vikunja"\n'
                'database:\n'
                '  type: ~\n'
                '  path: null\n'
                'files:\n'
                '  type: Null\n'
                '  basepath: ~\n'
                'mailer:\n'
                '  enabled: null\n'
                '  password:\n'
                '    file: "/etc/vikunja/smtp.pass"\n'
            )
            r = fx_null.run('install')
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn('admin', fx_null.vikunja_users())
        finally:
            fx_null.close()

        # Plain unquoted scalars for service.interface and service.publicurl remain accepted and reconciled
        fx_plain = VikunjaFixture()
        try:
            cfg = fx_plain.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: 127.0.0.1:9999\n'
                '  publicurl: https://tasks.plain.example/\n'
                '  secret: "' + ('a' * 64) + '"\n'
                f'  rootpath: "{fx_plain.root}/var/lib/vikunja"\n'
            )
            r_plain = fx_plain.run('install', AF_APP_PORT='8455')
            self.assertEqual(r_plain.returncode, 0, r_plain.stdout + r_plain.stderr)
            updated_plain = cfg.read_text()
            self.assertIn('  interface: "127.0.0.1:8455"\n', updated_plain)
            self.assertIn('  publicurl: https://tasks.plain.example/\n', updated_plain)
        finally:
            fx_plain.close()

        # Unquoted null publicurl (null/~/NULL) reads as empty upstream, so a resolved base domain fills it in.
        for null_form in ('null', '~', 'NULL'):
            with self.subTest(publicurl=null_form):
                fx_np = VikunjaFixture()
                try:
                    cfg = fx_np.root / 'etc/vikunja/config.yml'
                    cfg.parent.mkdir(parents=True, exist_ok=True)
                    cfg.write_text(
                        'service:\n'
                        f'  publicurl: {null_form}\n'
                        '  secret: "' + ('a' * 64) + '"\n'
                        f'  rootpath: "{fx_np.root}/var/lib/vikunja"\n'
                    )
                    r_np = fx_np.run('install', TEST_BASE_DOMAIN='nullpub.test')
                    self.assertEqual(r_np.returncode, 0, r_np.stdout + r_np.stderr)
                    updated_np = cfg.read_text()
                    self.assertIn('  publicurl: "https://vikunja.nullpub.test/"', updated_np)
                    self.assertEqual(len(re.findall(r'(?m)^  publicurl\s*:', updated_np)), 1, updated_np)
                finally:
                    fx_np.close()

        # Non-plain child lines (merge keys, flow mappings, "? key"), case-variant duplicate
        # sections/keys, and NBSP-prefixed keys are refused before any change.
        for label, body in (
            ('merge-key', 'base: &m\n  enabled: true\nmailer:\n  <<: *m\n'),
            ('flow-child', 'mailer:\n  {enabled: true}\n'),
            ('complex-key', 'files:\n  ? basepath\n  : /srv/x\n'),
            ('dup-section', 'service:\n  interface: "127.0.0.1:8404"\nSERVICE:\n  interface: ":3456"\n'),
            ('dup-child', 'files:\n  type: local\n  TYPE: s3\n'),
            ('nbsp-key', '\xa0service:\n  interface: ":3456"\n'),
        ):
            with self.subTest(refused=label):
                fx_bad = VikunjaFixture()
                try:
                    cfg = fx_bad.root / 'etc/vikunja/config.yml'
                    cfg.parent.mkdir(parents=True, exist_ok=True)
                    cfg.write_text(body, encoding='utf-8')
                    r_bad = fx_bad.run('install')
                    self.assertNotEqual(r_bad.returncode, 0, label)
                    self.assertFalse((fx_bad.root / 'install/.vikunja.lock').exists(), label)
                    self.assertFalse((fx_bad.root / 'opt/vikunja').exists(), label)
                finally:
                    fx_bad.close()

        # Indented root mapping is refused with a clear message, not a misleading rootpath error.
        fx_ind = VikunjaFixture()
        try:
            cfg = fx_ind.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text('  service:\n    interface: "127.0.0.1:8404"\n')
            r_ind = fx_ind.run('install')
            self.assertNotEqual(r_ind.returncode, 0)
            self.assertIn('Unsupported indented top-level YAML syntax', r_ind.stdout + r_ind.stderr)
        finally:
            fx_ind.close()

        # 2(e) + Round 5 N2: mailer.enabled truthiness matches viper/cast.ToBool on yaml.v3 bool/numeric/string forms
        for truthy_val in ('true', 'True', 'TRUE', '1', 't', 'T', '0x1', '0o7', '0b1', '1.0', '.inf', '.nan', '-2'):
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(
                    f'service:\n  rootpath: "{fx.root}/var/lib/vikunja"\n'
                    f'mailer:\n  enabled: {truthy_val}\n'
                )
                r = fx.run('install', MASTER_USER='admin', AF_ADMIN_EMAIL='')
                self.assertNotEqual(r.returncode, 0, f'Expected mailer.enabled={truthy_val} to refuse placeholder email')
                cmds_file = fx.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx.close()

        for falsy_val in ('yes', 'on', 'false', '0', '0x0', '0.0', '-0', '~', 'null'):
            fx = VikunjaFixture()
            try:
                cfg = fx.root / 'etc/vikunja/config.yml'
                cfg.parent.mkdir(parents=True, exist_ok=True)
                cfg.write_text(
                    'service:\n'
                    '  interface: "127.0.0.1:8404"\n'
                    '  secret: "' + ('b' * 64) + '"\n'
                    f'  rootpath: "{fx.root}/var/lib/vikunja"\n'
                    f'mailer:\n  enabled: {falsy_val}\n'
                )
                r = fx.run('install', MASTER_USER='admin', AF_ADMIN_EMAIL='')
                self.assertEqual(r.returncode, 0, f'Expected mailer.enabled={falsy_val} to be false: {r.stdout}\n{r.stderr}')
            finally:
                fx.close()

    def test_external_db_zero_users_seeding_and_password_rotation(self):
        # Round 4 item 3: external DB with 0 users seeds via PTY `user create` and honors AF_FORCE_PASSWORD_ROTATION
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        cfg.parent.mkdir(parents=True, exist_ok=True)
        cfg.write_text(
            'service:\n'
            '  interface: "127.0.0.1:8404"\n'
            '  secret: "' + ('e' * 64) + '"\n'
            f'  rootpath: "{self.fx.root}/var/lib/vikunja"\n'
            'database:\n'
            '  type: "postgres"\n'
            '  host: "127.0.0.1:5432"\n'
            '  database: "vikunja_ext"\n'
            '  user: "vikunja"\n'
            '  password: "pg-ext-password"\n'
        )
        ext_users_file = self.fx.root / 'external-users.json'
        ext_users_file.write_text('[]')

        # 0) Round 5 N3: invalid explicit AF_ADMIN_EMAIL on external DB is refused pre-mutation
        r_bad_email = self.fx.run('install', TEST_VERSION='2.8.0', AF_ADMIN_EMAIL='not-an-email')
        self.assertNotEqual(r_bad_email.returncode, 0)
        cmds_file_pre = self.fx.root / 'commands.jsonl'
        cmds_pre = cmds_file_pre.read_text() if cmds_file_pre.exists() else ''
        self.assertNotIn('"curl"', cmds_pre)
        self.assertNotIn('"pg_dump"', cmds_pre)

        # 1) Fresh/empty external DB (0 users) -> seeds admin via PTY user create
        r_seed = self.fx.run('install', TEST_VERSION='2.8.0', MASTER_USER='extadmin', MASTER_PASS='ext-seed-pass-1')
        self.assertEqual(r_seed.returncode, 0, r_seed.stdout + r_seed.stderr)
        self.assertFalse((self.fx.root / 'var/lib/vikunja/vikunja.db').exists())
        ext_users = json.loads(ext_users_file.read_text())
        self.assertEqual(len(ext_users), 1)
        self.assertEqual(ext_users[0]['username'], 'extadmin')
        self.assertEqual(ext_users[0]['email'], 'extadmin@localhost.localdomain')
        self.assertEqual(ext_users[0]['password'], 'ext-seed-pass-1')
        self.assertNotIn('ext-seed-pass-1', r_seed.stdout + r_seed.stderr)
        self.assertNotIn('ext-seed-pass-1', (self.fx.root / 'vikunja-invocations.jsonl').read_text())

        # 2) AF_FORCE_PASSWORD_ROTATION=1 with invalid password fails pre-mutation (before curl)
        (self.fx.root / 'commands.jsonl').unlink(missing_ok=True)
        r_bad_rot = self.fx.run(
            'reinstall',
            MASTER_USER='extadmin',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_FORCE_PASSWORD_ROTATION='1',
            MASTER_PASS='x' * 73,
        )
        self.assertNotEqual(r_bad_rot.returncode, 0)
        cmds_file = self.fx.root / 'commands.jsonl'
        self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')

        # 3) AF_FORCE_PASSWORD_ROTATION=1 (AF_KEEP_EXISTING_SECRETS=0) rotates password via PTY reset-password
        r_rot = self.fx.run(
            'reinstall',
            MASTER_USER='extadmin',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_FORCE_PASSWORD_ROTATION='1',
            MASTER_PASS='ext-rotated-pass-2',
        )
        self.assertEqual(r_rot.returncode, 0, r_rot.stdout + r_rot.stderr)
        ext_users2 = json.loads(ext_users_file.read_text())
        self.assertEqual(ext_users2[0]['password'], 'ext-rotated-pass-2')
        self.assertNotIn('ext-rotated-pass-2', r_rot.stdout + r_rot.stderr)

        # 4) Missing target user on external DB rotation skips with warning instead of failing
        r_skip = self.fx.run(
            'reinstall',
            MASTER_USER='someoneelse',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_FORCE_PASSWORD_ROTATION='1',
            MASTER_PASS='unused-pass-3',
        )
        self.assertEqual(r_skip.returncode, 0, r_skip.stdout + r_skip.stderr)
        self.assertEqual(json.loads(ext_users_file.read_text())[0]['password'], 'ext-rotated-pass-2')
        install_log = (self.fx.root / 'var/log/aetherflow/install-vikunja.log').read_text()
        self.assertIn('skipping password rotation', install_log)

    def test_user_list_stdout_fatal_diagnostics_and_control_char_paths(self):
        # Round 4 item 4(a): vikunja user list fatal printed only to stdout (empty stderr) is surfaced in diagnostics
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        cfg.parent.mkdir(parents=True, exist_ok=True)
        cfg.write_text(
            'service:\n'
            '  interface: "127.0.0.1:8404"\n'
            '  secret: "' + ('c' * 64) + '"\n'
            f'  rootpath: "{self.fx.root}/var/lib/vikunja"\n'
            'database:\n'
            '  type: "postgres"\n'
            '  host: "127.0.0.1:5432"\n'
            '  database: "vikunja_diag"\n'
            '  user: "vikunja"\n'
            '  password: "diag-secret"\n'
        )
        r_fail = self.fx.run('install', TEST_VIKUNJA_FAIL_MODE='list_fail_stdout')
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertIn('fatal: postgres connection refused', r_fail.stderr)
        self.assertNotIn('diag-secret', r_fail.stdout + r_fail.stderr)

        # Round 4 item 4(b): check_raw_path rejects ASCII control chars (< 0x20 or 0x7f) pre-mutation
        for ctrl_yaml in (
            r'"{root}/var/lib/vikunja/dir\x07bell"',
            r'"{root}/var/lib/vikunja/dir\eesc"',
            r'"{root}/var/lib/vikunja/dir\x7fdel"',
        ):
            fx = VikunjaFixture()
            try:
                c = fx.root / 'etc/vikunja/config.yml'
                c.parent.mkdir(parents=True, exist_ok=True)
                c.write_text(
                    f'service:\n  rootpath: "{fx.root}/var/lib/vikunja"\n'
                    f'files:\n  basepath: {ctrl_yaml.format(root=fx.root)}\n'
                )
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for control-char path {ctrl_yaml}')
                cmds_file = fx.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx.close()

    def test_round4_nits_email_port_publicurl_empty_dir_tmpwork_pgsocket(self):
        # 5(a): govalidator email TLD must start AND end with a letter
        for bad_email in ('admin@example.c0', 'admin@example.a', 'admin@example.1a'):
            fx = VikunjaFixture()
            try:
                r = fx.run('install', AF_ADMIN_EMAIL=bad_email)
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for email {bad_email}')
                cmds_file = fx.root / 'commands.jsonl'
                self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            finally:
                fx.close()

        # 5(b): Port canonicalization (leading zeros stripped)
        r_port = self.fx.run('install', AF_APP_PORT='08404')
        self.assertEqual(r_port.returncode, 0, r_port.stdout + r_port.stderr)
        cfg = self.fx.root / 'etc/vikunja/config.yml'
        self.assertIn('  interface: "127.0.0.1:8404"', cfg.read_text())
        self.assertNotIn(':08404', cfg.read_text())
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8404/api/v1/info' for p in probes))

        # 5(d): Operator-edited publicurl matching https://vikunja.<domain>/ WITHOUT # aetherflow-managed
        #       is preserved untouched even when the AetherFlow header is still present
        no_marker = re.sub(
            r'(?m)^  publicurl:.*$',
            '  publicurl: "https://vikunja.operator-owned.example/"',
            cfg.read_text(),
        )
        cfg.write_text(no_marker)
        r_keep = self.fx.run('reinstall', TEST_BASE_DOMAIN='other-domain.test')
        self.assertEqual(r_keep.returncode, 0, r_keep.stdout + r_keep.stderr)
        self.assertIn('  publicurl: "https://vikunja.operator-owned.example/"', cfg.read_text())
        self.assertNotIn('vikunja.other-domain.test', cfg.read_text())

        # 5(e): Pre-existing EMPTY dir owned by root outside /var/lib/vikunja is refused & never chowned/chmodded
        fx_empty = VikunjaFixture()
        try:
            pre_empty = fx_empty.root / 'var/mail'
            pre_empty.mkdir(parents=True, exist_ok=True)
            pre_empty.chmod(0o755)
            c = fx_empty.root / 'etc/vikunja/config.yml'
            c.parent.mkdir(parents=True, exist_ok=True)
            c.write_text(
                f'service:\n  rootpath: "{fx_empty.root}/var/lib/vikunja"\n'
                f'files:\n  basepath: "{pre_empty}"\n'
            )
            r_emp = fx_empty.run('install')
            self.assertNotEqual(r_emp.returncode, 0)
            self.assertEqual(pre_empty.stat().st_mode & 0o777, 0o755)
            cmds_file = fx_empty.root / 'commands.jsonl'
            self.assertNotIn('"chown"', cmds_file.read_text() if cmds_file.exists() else '')
        finally:
            fx_empty.close()

        # 5(f): TMP_WORK cleaned up even when stage_app_archive fails internally (e.g. interrupted backup)
        fx_stage = VikunjaFixture()
        try:
            pending_bk = fx_stage.root / 'opt/vikunja.af-backup.abc123'
            pending_bk.mkdir(parents=True, exist_ok=True)
            (pending_bk / '.af-archive-owner').write_text('af-vikunja\n')
            (pending_bk / '.af-archive-pending').write_text('')
            r_sf = fx_stage.run('install')
            self.assertNotEqual(r_sf.returncode, 0)
            self.assertFalse(list((fx_stage.root / 'tmp/scratch').glob('vikunja-work-*')))
        finally:
            fx_stage.close()

        # 5(g): PostgreSQL Unix socket with :port refused pre-download; plain Unix socket accepted
        fx_pgsock_bad = VikunjaFixture()
        try:
            c = fx_pgsock_bad.root / 'etc/vikunja/config.yml'
            c.parent.mkdir(parents=True, exist_ok=True)
            c.write_text(
                f'service:\n  rootpath: "{fx_pgsock_bad.root}/var/lib/vikunja"\n'
                'database:\n  type: "postgres"\n  host: "/var/run/postgresql:5433"\n  database: "vikunja"\n'
            )
            r_pgb = fx_pgsock_bad.run('update')
            self.assertNotEqual(r_pgb.returncode, 0)
            cmds_file = fx_pgsock_bad.root / 'commands.jsonl'
            self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
        finally:
            fx_pgsock_bad.close()

        fx_pgsock_ok = VikunjaFixture()
        try:
            c = fx_pgsock_ok.root / 'etc/vikunja/config.yml'
            c.parent.mkdir(parents=True, exist_ok=True)
            c.write_text(
                'service:\n  interface: "127.0.0.1:8404"\n  secret: "' + ('d' * 64) + '"\n'
                f'  rootpath: "{fx_pgsock_ok.root}/var/lib/vikunja"\n'
                'database:\n  type: "postgres"\n  host: "/var/run/postgresql"\n  database: "vikunja"\n'
            )
            r_pgo = fx_pgsock_ok.run('update')
            self.assertEqual(r_pgo.returncode, 0, r_pgo.stdout + r_pgo.stderr)
        finally:
            fx_pgsock_ok.close()

    def test_remover_delete_data_reports_unpurged_custom_paths_and_external_db(self):
        # Round 4 item 6: DELETE_DATA=true reports custom paths outside /var/lib/vikunja and external DBs
        # Case A: custom rootpath, files.basepath, and SQLite database.path outside /var/lib/vikunja
        fx_cust = VikunjaFixture()
        try:
            custom_root = fx_cust.root / 'srv/vikunja-custom-root'
            custom_files = fx_cust.root / 'srv/vikunja-custom-files'
            custom_db = fx_cust.root / 'srv/vikunja-custom-db/tasks.db'
            cfg = fx_cust.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('a' * 64) + '"\n'
                f'  rootpath: "{custom_root}"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{custom_db}"\n'
                'files:\n'
                f'  basepath: "{custom_files}"\n'
            )
            r_in = fx_cust.run('install')
            self.assertEqual(r_in.returncode, 0, r_in.stdout + r_in.stderr)
            sentinel = custom_files / 'keep.bin'
            sentinel.write_bytes(b'do-not-delete')

            r_rm = fx_cust.run('remove', DELETE_DATA='true')
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            self.assertIn(f'custom service.rootpath={custom_root}', r_rm.stdout)
            self.assertIn(f'custom files.basepath={custom_files}', r_rm.stdout)
            self.assertIn(f'custom SQLite database.path={custom_db}', r_rm.stdout)
            # Custom paths outside /var/lib/vikunja are NOT purged; /var/lib/vikunja & /etc/vikunja ARE purged
            self.assertTrue(sentinel.exists())
            self.assertTrue(custom_db.exists())
            self.assertFalse((fx_cust.root / 'var/lib/vikunja').exists())
            self.assertFalse((fx_cust.root / 'etc/vikunja').exists())
        finally:
            fx_cust.close()

        # Case B: external PostgreSQL database reported without leaking password
        fx_pg = VikunjaFixture()
        try:
            cfg = fx_pg.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('b' * 64) + '"\n'
                f'  rootpath: "{fx_pg.root}/var/lib/vikunja"\n'
                'database:\n'
                '  type: "postgres"\n'
                '  host: "127.0.0.1:5432"\n'
                '  database: "vikunja_ext_keep"\n'
                '  user: "vikunja"\n'
                '  password: "super-secret-db-pass"\n'
            )
            r_in = fx_pg.run('install')
            self.assertEqual(r_in.returncode, 0, r_in.stdout + r_in.stderr)
            r_rm = fx_pg.run('remove', DELETE_DATA='true')
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            self.assertIn("external postgres database 'vikunja_ext_keep' on '127.0.0.1:5432'", r_rm.stdout)
            self.assertNotIn('super-secret-db-pass', r_rm.stdout + r_rm.stderr)
        finally:
            fx_pg.close()


        # Case C (Round 5 item 5): symlinked /etc/vikunja is refused for DELETE_DATA inspection
        # and the symlink target is never read or deleted.
        fx_sym = VikunjaFixture()
        try:
            decoy_etc = fx_sym.root / 'tmp/decoy-vikunja-etc'
            decoy_etc.mkdir(parents=True, exist_ok=True)
            decoy_cfg = decoy_etc / 'config.yml'
            decoy_cfg.write_text(
                'service:\n'
                '  rootpath: "/srv/decoy-root"\n'
                'database:\n'
                '  type: "postgres"\n'
                '  host: "127.0.0.1:5432"\n'
                '  database: "vikunja_decoy_db"\n'
            )
            etc_link = fx_sym.root / 'etc/vikunja'
            etc_link.parent.mkdir(parents=True, exist_ok=True)
            etc_link.symlink_to(decoy_etc)

            r_rm = fx_sym.run('remove', DELETE_DATA='true')
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            self.assertNotIn('vikunja_decoy_db', r_rm.stdout)
            self.assertNotIn('/srv/decoy-root', r_rm.stdout)
            self.assertTrue(decoy_cfg.is_file(), 'Remover deleted target of symlinked /etc/vikunja')
            self.assertFalse(etc_link.exists() or etc_link.is_symlink())
        finally:
            fx_sym.close()

        # Case D (Round 5 item 5): BOM-prefixed config.yml still reports the FIRST section on DELETE_DATA=true
        fx_bom = VikunjaFixture()
        try:
            custom_root = fx_bom.root / 'srv/vikunja-bom-root'
            cfg = fx_bom.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                '\ufeffservice:\n'
                f'  rootpath: "{custom_root}"\n'
                'database:\n'
                '  type: "postgres"\n'
                '  host: "127.0.0.1:5432"\n'
                '  database: "vikunja_bom_db"\n',
                encoding='utf-8',
            )
            r_rm = fx_bom.run('remove', DELETE_DATA='true')
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            self.assertIn(f'custom service.rootpath={custom_root}', r_rm.stdout)
            self.assertIn("external postgres database 'vikunja_bom_db' on '127.0.0.1:5432'", r_rm.stdout)
        finally:
            fx_bom.close()

    def test_round6_root_never_follows_service_user_symlinks_pre_or_post_stop(self):
        # Round 6: root must NEVER follow service-user symlinks inside /var/lib/vikunja or custom
        # data dirs — neither when pre-planted before install/update NOR when planted while
        # af-vikunja is still running (after pre-flight, before stage_app_archive stops the service).

        # 1) Pre-planted /var/lib/vikunja/files -> <outside_dir> refuses pre-mutation;
        #    outside dir mode/owner/contents remain completely untouched.
        fx1 = VikunjaFixture()
        try:
            outside = fx1.root / 'srv/outside-target-1'
            outside.mkdir(parents=True, exist_ok=True)
            outside.chmod(0o755)
            sentinel = outside / 'keep.txt'
            sentinel.write_text('untouched-1\n')
            sentinel.chmod(0o644)
            (fx1.root / 'ownership.json').write_text(json.dumps({str(outside): ['root', 'root']}))

            state_dir = fx1.root / 'var/lib/vikunja'
            state_dir.mkdir(parents=True, exist_ok=True)
            (state_dir / 'files').symlink_to(outside)

            r = fx1.run('install')
            self.assertNotEqual(r.returncode, 0, 'Expected refusal for symlinked /var/lib/vikunja/files')
            self.assertEqual(outside.stat().st_mode & 0o777, 0o755)
            self.assertEqual(sentinel.read_text(), 'untouched-1\n')
            self.assertEqual(sentinel.stat().st_mode & 0o777, 0o644)
            self.assertEqual(sorted(p.name for p in outside.iterdir()), ['keep.txt'])
            own = json.loads((fx1.root / 'ownership.json').read_text())
            self.assertEqual(own.get(str(outside)), ['root', 'root'])
            cmds_file = fx1.root / 'commands.jsonl'
            self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
            self.assertFalse((fx1.root / 'opt/vikunja').exists())
        finally:
            fx1.close()

        # 2) Pre-planted intermediate symlink /var/lib/vikunja/sub -> <outside_dir> for
        #    files.basepath, database.path, and service.rootpath refuses pre-mutation and never
        #    touches or creates children inside <outside_dir>.
        for label, cfg_body in (
            (
                'files-intermediate',
                'service:\n  rootpath: "{root}/var/lib/vikunja"\n'
                'files:\n  basepath: "{root}/var/lib/vikunja/sub/files"\n',
            ),
            (
                'db-intermediate',
                'service:\n  rootpath: "{root}/var/lib/vikunja"\n'
                'database:\n  type: "sqlite"\n  path: "{root}/var/lib/vikunja/sub/db/vikunja.db"\n',
            ),
            (
                'rootpath-intermediate',
                'service:\n  rootpath: "{root}/var/lib/vikunja/sub/root"\n'
                'database:\n  type: "sqlite"\n  path: "{root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n  basepath: "{root}/var/lib/vikunja/files"\n',
            ),
        ):
            with self.subTest(preplanted=label):
                fx2 = VikunjaFixture()
                try:
                    outside = fx2.root / f'srv/outside-{label}'
                    outside.mkdir(parents=True, exist_ok=True)
                    outside.chmod(0o755)
                    sentinel = outside / 'keep.txt'
                    sentinel.write_text(f'untouched-{label}\n')
                    (fx2.root / 'ownership.json').write_text(json.dumps({str(outside): ['root', 'root']}))

                    state_dir = fx2.root / 'var/lib/vikunja'
                    state_dir.mkdir(parents=True, exist_ok=True)
                    (state_dir / 'sub').symlink_to(outside)

                    cfg = fx2.root / 'etc/vikunja/config.yml'
                    cfg.parent.mkdir(parents=True, exist_ok=True)
                    cfg.write_text(cfg_body.format(root=fx2.root))

                    r = fx2.run('update')
                    self.assertNotEqual(r.returncode, 0, f'Expected refusal for {label}')
                    self.assertEqual(outside.stat().st_mode & 0o777, 0o755)
                    self.assertEqual(sorted(p.name for p in outside.iterdir()), ['keep.txt'])
                    self.assertEqual(sentinel.read_text(), f'untouched-{label}\n')
                    own = json.loads((fx2.root / 'ownership.json').read_text())
                    self.assertEqual(own.get(str(outside)), ['root', 'root'])
                    cmds_file = fx2.root / 'commands.jsonl'
                    self.assertNotIn('"curl"', cmds_file.read_text() if cmds_file.exists() else '')
                finally:
                    fx2.close()

        # 3) TOCTOU race during update: af-vikunja is running during download and swaps
        #    /var/lib/vikunja/files -> <outside_dir> AFTER pre-flight passes and BEFORE
        #    stage_app_archive stops the service. Root must NOT mkdir/chmod/chown <outside_dir>
        #    before stop, must refuse via dir_fd + O_NOFOLLOW|O_DIRECTORY after stop, and must
        #    roll back to v2.7.1 with <outside_dir> untouched.
        fx3 = VikunjaFixture()
        try:
            self.assertEqual(fx3.run('install', TEST_VERSION='2.7.1').returncode, 0)
            outside = fx3.root / 'srv/outside-race-files'
            outside.mkdir(parents=True, exist_ok=True)
            outside.chmod(0o755)
            sentinel = outside / 'keep.txt'
            sentinel.write_text('race-untouched\n')
            own_file = fx3.root / 'ownership.json'
            own = json.loads(own_file.read_text())
            own[str(outside)] = ['root', 'root']
            own_file.write_text(json.dumps(own))

            files_dir = fx3.root / 'var/lib/vikunja/files'
            r_race = fx3.run(
                'update',
                TEST_VERSION='2.8.0',
                TEST_PLANT_SYMLINK_SPEC=f'{files_dir}->{outside}',
            )
            self.assertNotEqual(r_race.returncode, 0, 'Expected post-stop dir_fd refusal on raced files symlink')
            self.assertIn('Refusing symlinked Vikunja directory component', r_race.stderr)
            self.assertEqual(outside.stat().st_mode & 0o777, 0o755)
            self.assertEqual(sorted(p.name for p in outside.iterdir()), ['keep.txt'])
            self.assertEqual(sentinel.read_text(), 'race-untouched\n')
            own_after = json.loads(own_file.read_text())
            self.assertEqual(own_after.get(str(outside)), ['root', 'root'])
            self.assertEqual((fx3.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
            self.assertTrue((fx3.root / 'systemd-state/af-vikunja.active').exists())
        finally:
            fx3.close()

        # 4) TOCTOU race with intermediate symlink under /var/lib/vikunja/sub -> <outside_dir>
        #    and custom files.basepath=/var/lib/vikunja/sub/files planted during download.
        fx4 = VikunjaFixture()
        try:
            cfg = fx4.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('a' * 64) + '"\n'
                f'  rootpath: "{fx4.root}/var/lib/vikunja"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{fx4.root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n'
                f'  basepath: "{fx4.root}/var/lib/vikunja/sub/files"\n'
            )
            self.assertEqual(fx4.run('install', TEST_VERSION='2.7.1').returncode, 0)
            outside = fx4.root / 'srv/outside-race-intermediate'
            outside.mkdir(parents=True, exist_ok=True)
            outside.chmod(0o755)
            (outside / 'keep.txt').write_text('intermediate-race-untouched\n')
            own_file = fx4.root / 'ownership.json'
            own = json.loads(own_file.read_text())
            own[str(outside)] = ['root', 'root']
            own_file.write_text(json.dumps(own))

            sub_dir = fx4.root / 'var/lib/vikunja/sub'
            r_race = fx4.run(
                'update',
                TEST_VERSION='2.8.0',
                TEST_PLANT_SYMLINK_SPEC=f'{sub_dir}->{outside}',
            )
            self.assertNotEqual(r_race.returncode, 0)
            self.assertIn('Refusing symlinked Vikunja directory component', r_race.stderr)
            self.assertEqual(outside.stat().st_mode & 0o777, 0o755)
            self.assertEqual(sorted(p.name for p in outside.iterdir()), ['keep.txt'])
            own_after = json.loads(own_file.read_text())
            self.assertEqual(own_after.get(str(outside)), ['root', 'root'])
            self.assertEqual((fx4.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
            self.assertTrue((fx4.root / 'systemd-state/af-vikunja.active').exists())
            self.assertFalse(list((fx4.root / 'opt').glob('vikunja.af-backup.*/.af-archive-pending')))
        finally:
            fx4.close()

        # 5) TOCTOU race on SQLite -wal sidecar planted during download: refused via dir_fd + O_NOFOLLOW;
        #    outside target file mode/owner/contents are unchanged.
        fx5 = VikunjaFixture()
        try:
            self.assertEqual(fx5.run('install', TEST_VERSION='2.7.1').returncode, 0)
            outside_file = fx5.root / 'srv/outside-secret.txt'
            outside_file.parent.mkdir(parents=True, exist_ok=True)
            outside_file.write_text('root-owned-secret\n')
            outside_file.chmod(0o644)
            own_file = fx5.root / 'ownership.json'
            own = json.loads(own_file.read_text())
            own[str(outside_file)] = ['root', 'root']
            own_file.write_text(json.dumps(own))

            wal_path = fx5.root / 'var/lib/vikunja/vikunja.db-wal'
            r_wal = fx5.run(
                'update',
                TEST_VERSION='2.8.0',
                TEST_PLANT_SYMLINK_SPEC=f'{wal_path}->{outside_file}',
            )
            self.assertNotEqual(r_wal.returncode, 0)
            self.assertIn('Refusing symlinked Vikunja SQLite path', r_wal.stderr)
            self.assertEqual(outside_file.stat().st_mode & 0o777, 0o644)
            self.assertEqual(outside_file.read_text(), 'root-owned-secret\n')
            own_after = json.loads(own_file.read_text())
            self.assertEqual(own_after.get(str(outside_file)), ['root', 'root'])
        finally:
            fx5.close()

        # 6) Custom-dir failure recovery: when a run creates a new custom dir (and empty
        #    intermediate parent) post-stop and fails later (e.g. readiness), rollback rmdirs
        #    the empty run-created dirs in reverse order so no orphaned root-owned dirs remain
        #    and the next run's preflight passes cleanly.
        fx6 = VikunjaFixture()
        try:
            custom_parent = fx6.root / 'srv/new-custom-recovery'
            custom_files = custom_parent / 'files'
            cfg = fx6.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('c' * 64) + '"\n'
                f'  rootpath: "{fx6.root}/var/lib/vikunja"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{fx6.root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n'
                f'  basepath: "{custom_files}"\n'
            )
            r_fail = fx6.run('install', TEST_FAILURE='readiness')
            self.assertNotEqual(r_fail.returncode, 0)
            self.assertFalse(custom_files.exists())
            self.assertFalse(custom_parent.exists())

            # Next run must pass preflight cleanly
            r_retry = fx6.run('install')
            self.assertEqual(r_retry.returncode, 0, r_retry.stdout + r_retry.stderr)
            self.assertTrue((fx6.root / 'install/.vikunja.lock').exists())
            self.assertTrue(custom_files.is_dir())
            self.assertEqual(custom_files.stat().st_mode & 0o777, 0o750)
            own = json.loads((fx6.root / 'ownership.json').read_text())
            self.assertEqual(own.get(str(custom_files)), ['vikunja', 'vikunja'])
        finally:
            fx6.close()

        # 7) Remover DELETE_DATA=true with pre-planted /var/lib/vikunja/files -> <outside_dir>
        #    purges /var/lib/vikunja without following the symlink into <outside_dir>.
        fx7 = VikunjaFixture()
        try:
            self.assertEqual(fx7.run('install').returncode, 0)
            outside = fx7.root / 'srv/outside-remove-target'
            outside.mkdir(parents=True, exist_ok=True)
            outside.chmod(0o755)
            sentinel = outside / 'precious.txt'
            sentinel.write_text('must-survive-purge\n')

            files_dir = fx7.root / 'var/lib/vikunja/files'
            shutil.rmtree(files_dir)
            files_dir.symlink_to(outside)

            r_rm = fx7.run('remove', DELETE_DATA='true')
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            self.assertFalse((fx7.root / 'var/lib/vikunja').exists())
            self.assertTrue(outside.is_dir())
            self.assertEqual(outside.stat().st_mode & 0o777, 0o755)
            self.assertEqual(sentinel.read_text(), 'must-survive-purge\n')
        finally:
            fx7.close()

    def test_round7_raced_db_parent_and_custom_dir_symlinks_refused_before_staging(self):
        # Round 7 item 1 (HIGH): raced DB-parent symlink under /var/lib/vikunja/sub -> outside
        # planted during download must be refused AFTER stopping af-vikunja and BEFORE
        # stage_app_archive runs: no outside file copied, no incomplete_rollback,
        # no .af-archive-pending, af-vikunja restarted, clear refusal error, and retry unblocked.
        fx = VikunjaFixture()
        try:
            cfg = fx.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('a' * 64) + '"\n'
                f'  rootpath: "{fx.root}/var/lib/vikunja"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{fx.root}/var/lib/vikunja/sub/vikunja.db"\n'
                'files:\n'
                f'  basepath: "{fx.root}/var/lib/vikunja/files"\n'
            )
            r_init = fx.run('install', TEST_VERSION='2.7.1')
            self.assertEqual(r_init.returncode, 0, r_init.stdout + r_init.stderr)
            backups_before = {p.name for p in (fx.root / 'opt').glob('vikunja.af-backup.*')}

            # Preserve real sub dir so we can restore it to prove later updates are not blocked.
            sub_dir = fx.root / 'var/lib/vikunja/sub'
            saved_db = (sub_dir / 'vikunja.db').read_bytes()

            outside = fx.root / 'srv/outside-db-race'
            outside.mkdir(parents=True, exist_ok=True)
            outside.chmod(0o755)
            outside_db = outside / 'vikunja.db'
            outside_db.write_bytes(b'OUTSIDE-HOST-SECRET-DATA\n')
            outside_db.chmod(0o644)
            own_file = fx.root / 'ownership.json'
            own = json.loads(own_file.read_text())
            own[str(outside)] = ['root', 'root']
            own[str(outside_db)] = ['root', 'root']
            own_file.write_text(json.dumps(own))

            r_race = fx.run(
                'update',
                TEST_VERSION='2.8.0',
                TEST_PLANT_SYMLINK_SPEC=f'{sub_dir}->{outside}',
            )
            self.assertNotEqual(r_race.returncode, 0)
            combined = r_race.stdout + r_race.stderr
            self.assertIn('Refusing symlinked Vikunja', r_race.stderr)
            self.assertNotIn('incomplete_rollback', combined)
            self.assertNotIn('incomplete-rollback', combined)
            install_log = (fx.root / 'var/log/aetherflow/install-vikunja.log').read_text()
            self.assertNotIn('incomplete_rollback', install_log)
            self.assertNotIn('incomplete-rollback', install_log)

            # No new backup directory created, no .af-archive-pending, no outside file copied
            backups_after = {p.name for p in (fx.root / 'opt').glob('vikunja.af-backup.*')}
            self.assertEqual(backups_after, backups_before)
            self.assertFalse(list((fx.root / 'opt').glob('vikunja.af-backup.*/.af-archive-pending')))
            for bk_dir in (fx.root / 'opt').glob('vikunja.af-backup.*'):
                for item in bk_dir.rglob('*'):
                    if item.is_file():
                        self.assertNotIn(b'OUTSIDE-HOST-SECRET-DATA', item.read_bytes())

            # Outside target untouched, old service restarted, old version preserved, scratch cleaned
            self.assertEqual(outside.stat().st_mode & 0o777, 0o755)
            self.assertEqual(outside_db.stat().st_mode & 0o777, 0o644)
            self.assertEqual(outside_db.read_bytes(), b'OUTSIDE-HOST-SECRET-DATA\n')
            own_after = json.loads(own_file.read_text())
            self.assertEqual(own_after.get(str(outside)), ['root', 'root'])
            self.assertEqual(own_after.get(str(outside_db)), ['root', 'root'])
            self.assertTrue((fx.root / 'systemd-state/af-vikunja.active').exists())
            self.assertEqual((fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
            self.assertFalse(list((fx.root / 'tmp/scratch').glob('vikunja-work-*')))

            # Restoring sub to a real directory allows the next update to succeed cleanly
            sub_dir.unlink()
            sub_dir.mkdir(mode=0o750)
            (sub_dir / 'vikunja.db').write_bytes(saved_db)
            (sub_dir / 'vikunja.db').chmod(0o600)
            own_after[str(sub_dir)] = ['vikunja', 'vikunja']
            own_after[str(sub_dir / 'vikunja.db')] = ['vikunja', 'vikunja']
            own_file.write_text(json.dumps(own_after))
            r_next = fx.run('update', TEST_VERSION='2.8.0')
            self.assertEqual(r_next.returncode, 0, r_next.stdout + r_next.stderr)
            self.assertEqual((fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.8.0')
        finally:
            fx.close()

        # Round 7 item 1 / Opus N1: race test for a pre-existing custom directory outside
        # /var/lib/vikunja (vikunja-owned custom root containing a raced child sub -> outside).
        fx_c = VikunjaFixture()
        try:
            custom_root = fx_c.root / 'srv/custom-preexisting'
            custom_sub = custom_root / 'sub'
            custom_sub.mkdir(parents=True, exist_ok=True)
            custom_root.chmod(0o750)
            custom_sub.chmod(0o750)
            (fx_c.root / 'users/vikunja').touch()
            (fx_c.root / 'ownership.json').write_text(json.dumps({
                str(custom_root): ['vikunja', 'vikunja'],
                str(custom_sub): ['vikunja', 'vikunja'],
            }))
            cfg = fx_c.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('b' * 64) + '"\n'
                f'  rootpath: "{custom_root}"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{custom_sub}/vikunja.db"\n'
                'files:\n'
                f'  basepath: "{custom_sub}"\n'
            )
            r_init = fx_c.run('install', TEST_VERSION='2.7.1')
            self.assertEqual(r_init.returncode, 0, r_init.stdout + r_init.stderr)
            backups_before = {p.name for p in (fx_c.root / 'opt').glob('vikunja.af-backup.*')}

            outside = fx_c.root / 'srv/outside-custom-race'
            outside.mkdir(parents=True, exist_ok=True)
            outside.chmod(0o755)
            outside_db = outside / 'vikunja.db'
            outside_db.write_bytes(b'OUTSIDE-CUSTOM-SECRET\n')
            outside_db.chmod(0o644)
            own_file = fx_c.root / 'ownership.json'
            own = json.loads(own_file.read_text())
            own[str(outside)] = ['root', 'root']
            own[str(outside_db)] = ['root', 'root']
            own_file.write_text(json.dumps(own))

            r_race = fx_c.run(
                'update',
                TEST_VERSION='2.8.0',
                TEST_PLANT_SYMLINK_SPEC=f'{custom_sub}->{outside}',
            )
            self.assertNotEqual(r_race.returncode, 0)
            self.assertIn('Refusing symlinked Vikunja', r_race.stderr)
            self.assertNotIn('incomplete_rollback', r_race.stdout + r_race.stderr)
            self.assertNotIn('incomplete-rollback', r_race.stdout + r_race.stderr)
            backups_after = {p.name for p in (fx_c.root / 'opt').glob('vikunja.af-backup.*')}
            self.assertEqual(backups_after, backups_before)
            self.assertFalse(list((fx_c.root / 'opt').glob('vikunja.af-backup.*/.af-archive-pending')))
            self.assertEqual(outside.stat().st_mode & 0o777, 0o755)
            self.assertEqual(outside_db.stat().st_mode & 0o777, 0o644)
            self.assertEqual(outside_db.read_bytes(), b'OUTSIDE-CUSTOM-SECRET\n')
            own_after = json.loads(own_file.read_text())
            self.assertEqual(own_after.get(str(outside)), ['root', 'root'])
            self.assertEqual(own_after.get(str(outside_db)), ['root', 'root'])
            self.assertTrue((fx_c.root / 'systemd-state/af-vikunja.active').exists())
            self.assertEqual((fx_c.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
            self.assertFalse(list((fx_c.root / 'tmp/scratch').glob('vikunja-work-*')))
        finally:
            fx_c.close()

    def test_round7_shortest_first_custom_dir_creation_and_rollback_cleanup(self):
        # Round 7 item 2 (MEDIUM): service.rootpath=/srv/vk/root + database.path=/srv/vk/vikunja.db
        # with an injected failure after the first directory creation.
        # Sub-case A: empty dirs created in the failed run are rmdir'd in reverse order on rollback,
        #             and the retry passes preflight cleanly.
        fx = VikunjaFixture()
        try:
            vk_parent = fx.root / 'srv/vk'
            vk_root = vk_parent / 'root'
            cfg = fx.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('c' * 64) + '"\n'
                f'  rootpath: "{vk_root}"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{vk_parent}/vikunja.db"\n'
            )
            r_fail = fx.run('install', TEST_FAIL_CHOWN_TARGET=str(vk_root))
            self.assertNotEqual(r_fail.returncode, 0)
            self.assertIn(f'Simulated chown failure on {vk_root}', r_fail.stderr)
            # Shortest-path-first created vk_parent FIRST (as vikunja:vikunja) and then vk_root;
            # rollback rmdir'd both empty run-created dirs in reverse order.
            self.assertFalse(vk_root.exists())
            self.assertFalse(vk_parent.exists())

            r_retry = fx.run('install')
            self.assertEqual(r_retry.returncode, 0, r_retry.stdout + r_retry.stderr)
            self.assertTrue((fx.root / 'install/.vikunja.lock').exists())
            self.assertTrue(vk_parent.is_dir())
            self.assertTrue(vk_root.is_dir())
            own = json.loads((fx.root / 'ownership.json').read_text())
            self.assertEqual(own.get(str(vk_parent)), ['vikunja', 'vikunja'])
            self.assertEqual(own.get(str(vk_root)), ['vikunja', 'vikunja'])
        finally:
            fx.close()

        # Sub-case B: if the first-created shared parent (/srv/vk) becomes non-empty before failure,
        #             rollback removes the empty child (/srv/vk/root), leaves non-empty /srv/vk
        #             intact AND already vikunja:vikunja 0750 (thanks to shortest-path-first),
        #             so the retry still passes preflight!
        fx_ne = VikunjaFixture()
        try:
            vk_parent = fx_ne.root / 'srv/vk'
            vk_root = vk_parent / 'root'
            cfg = fx_ne.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('d' * 64) + '"\n'
                f'  rootpath: "{vk_root}"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{vk_parent}/vikunja.db"\n'
            )
            marker_in_parent = vk_parent / 'marker.txt'
            r_fail = fx_ne.run(
                'install',
                TEST_FAIL_CHOWN_TARGET=str(vk_root),
                TEST_FAIL_CHOWN_TOUCH_FILE=str(marker_in_parent),
            )
            self.assertNotEqual(r_fail.returncode, 0)
            self.assertFalse(vk_root.exists())
            self.assertTrue(vk_parent.is_dir())
            self.assertTrue(marker_in_parent.is_file())
            self.assertEqual(vk_parent.stat().st_mode & 0o777, 0o750)
            own = json.loads((fx_ne.root / 'ownership.json').read_text())
            self.assertEqual(own.get(str(vk_parent)), ['vikunja', 'vikunja'])

            r_retry = fx_ne.run('install')
            self.assertEqual(r_retry.returncode, 0, r_retry.stdout + r_retry.stderr)
            self.assertTrue(marker_in_parent.is_file())
            self.assertTrue((fx_ne.root / 'install/.vikunja.lock').exists())
        finally:
            fx_ne.close()

        # Sub-case C: pre-existing custom parent (/srv/vk-pre) is NEVER removed on rollback even if empty.
        fx_pre = VikunjaFixture()
        try:
            vk_pre = fx_pre.root / 'srv/vk-pre'
            vk_pre.mkdir(parents=True, exist_ok=True)
            vk_pre.chmod(0o750)
            vk_child = vk_pre / 'root'
            (fx_pre.root / 'users/vikunja').touch()
            (fx_pre.root / 'ownership.json').write_text(json.dumps({str(vk_pre): ['vikunja', 'vikunja']}))
            cfg = fx_pre.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('e' * 64) + '"\n'
                f'  rootpath: "{vk_child}"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{vk_pre}/vikunja.db"\n'
            )
            r_fail = fx_pre.run('install', TEST_FAIL_CHOWN_TARGET=str(vk_child))
            self.assertNotEqual(r_fail.returncode, 0)
            self.assertFalse(vk_child.exists())
            self.assertTrue(vk_pre.is_dir(), 'Rollback must never rmdir a pre-existing directory')
        finally:
            fx_pre.close()

    def test_round7_fd_fchown_walker_under_unshare_r(self):
        # Round 7 item 3 (Opus L2): exercise the production euid==0 fd-based fchown/fchmod branch
        # under `unshare -r` with a failing spy `chown` first in PATH (proving pathname `chown -h`
        # is NEVER invoked when euid==0), an overridable owner (`0:0`), and symlink refusal leaving
        # an outside directory and file completely untouched.
        unshare_bin = shutil.which('unshare')
        if not unshare_bin:
            self.skipTest('unshare binary not available')
        probe = subprocess.run([unshare_bin, '-r', '/bin/true'], capture_output=True, text=True)
        if probe.returncode != 0:
            self.skipTest(f'unshare -r unavailable in this environment: {probe.stderr.strip()}')

        installer_src = (ROOT / 'packages/package/install/installpackage-vikunja').read_text()

        def extract_fn(name):
            m = re.search(rf'(?ms)^{re.escape(name)}\(\) \{{.*?^\}}', installer_src)
            self.assertIsNotNone(m, f'Could not extract {name} from installpackage-vikunja')
            return m.group(0)

        dir_fn = extract_fn('vikunja_ensure_dir_nofollow')
        sql_fn = extract_fn('vikunja_secure_sqlite_files_nofollow')

        with tempfile.TemporaryDirectory(prefix='af-vikunja-unshare-', dir='/var/tmp') as td:
            base = Path(td)
            spy_bin = base / 'spy-bin'
            spy_bin.mkdir(mode=0o755)
            spy_chown = spy_bin / 'chown'
            spy_log = base / 'spy-chown-called'
            spy_chown.write_text(f'#!/bin/sh\necho called > "{spy_log}"\nexit 99\n')
            spy_chown.chmod(0o755)

            managed = base / 'var/lib/vikunja'
            managed.mkdir(parents=True, mode=0o750)
            outside_dir = base / 'outside-dir'
            outside_dir.mkdir(mode=0o755)
            (outside_dir / 'keep.txt').write_text('outside-dir-ok\n')
            outside_file = base / 'outside-file.txt'
            outside_file.write_text('outside-file-ok\n')
            outside_file.chmod(0o644)

            # Real SQLite files to tighten with fchmod+fchown under euid==0
            db_file = managed / 'vikunja.db'
            db_file.write_bytes(b'sqlite-bytes')
            db_file.chmod(0o644)
            wal_file = managed / 'vikunja.db-wal'
            wal_file.write_bytes(b'wal-bytes')
            wal_file.chmod(0o644)

            # Symlink traps
            (managed / 'symdir').symlink_to(outside_dir)
            (managed / 'symdb.db-wal').symlink_to(outside_file)

            harness = base / 'run-walker.sh'
            harness.write_text(
                '#!/bin/bash\n'
                'set -euo pipefail\n'
                f'export PATH="{spy_bin}:/usr/bin:/bin"\n'
                f'export VIKUNJA_MANAGED_ROOT="{managed}"\n'
                'VIKUNJA_RUN_CREATED_DIRS=()\n'
                'VIKUNJA_RUN_CREATED_INTERMEDIATE_DIRS=()\n'
                f'{dir_fn}\n'
                f'{sql_fn}\n'
                # 1) Create nested managed dir + outside custom dir with intermediate using fchown(0,0)
                f'vikunja_ensure_dir_nofollow "{managed}/nested/files" true true 0750 "0:0"\n'
                f'vikunja_ensure_dir_nofollow "{base}/custom-inter/leaf" true true 0750 "root:root"\n'
                # 2) Tighten SQLite DB + -wal using fchmod/fchown(0,0)
                f'vikunja_secure_sqlite_files_nofollow "{db_file}" true "0:0"\n'
                # 3) Symlinked dir must fail and leave outside_dir untouched
                f'if vikunja_ensure_dir_nofollow "{managed}/symdir" true true 0750 "0:0" 2>"{base}/dir.err"; then exit 11; fi\n'
                # 4) Symlinked -wal must fail and leave outside_file untouched
                f'if vikunja_secure_sqlite_files_nofollow "{managed}/symdb.db" true "0:0" 2>"{base}/sql.err"; then exit 12; fi\n'
            )
            harness.chmod(0o755)

            res = subprocess.run([unshare_bin, '-r', '/bin/bash', str(harness)], capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse(spy_log.exists(), 'Pathname chown fallback must NOT be invoked when euid==0')

            self.assertEqual((managed / 'nested').stat().st_mode & 0o777, 0o750)
            self.assertEqual((managed / 'nested/files').stat().st_mode & 0o777, 0o750)
            self.assertEqual((base / 'custom-inter').stat().st_mode & 0o777, 0o755)
            self.assertEqual((base / 'custom-inter/leaf').stat().st_mode & 0o777, 0o750)
            self.assertEqual(db_file.stat().st_mode & 0o777, 0o600)
            self.assertEqual(wal_file.stat().st_mode & 0o777, 0o600)

            self.assertIn('Refusing symlinked Vikunja directory component', (base / 'dir.err').read_text())
            self.assertIn('Refusing symlinked Vikunja SQLite path', (base / 'sql.err').read_text())
            self.assertEqual(outside_dir.stat().st_mode & 0o777, 0o755)
            self.assertEqual(sorted(p.name for p in outside_dir.iterdir()), ['keep.txt'])
            self.assertEqual(outside_file.stat().st_mode & 0o777, 0o644)
            self.assertEqual(outside_file.read_text(), 'outside-file-ok\n')

    def test_round7_intermediate_dir_receipt_and_remover_reporting(self):
        # Round 7 item 4 (Opus L3): run-created intermediate dirs outside /var/lib/vikunja are
        # created root:root 0755, recorded in /etc/vikunja/.af-created-intermediate-dirs (0600),
        # and reported by removepackage-vikunja on DELETE_DATA=true without purging them.
        fx = VikunjaFixture()
        try:
            # Mirror real Linux hosts where /srv pre-exists so only inter1 and inter2 are run-created.
            (fx.root / 'srv').mkdir(mode=0o755, exist_ok=True)
            inter1 = fx.root / 'srv/vk-inter-parent'
            inter2 = inter1 / 'nested'
            custom_files = inter2 / 'files'
            cfg = fx.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('f' * 64) + '"\n'
                f'  rootpath: "{fx.root}/var/lib/vikunja"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{fx.root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n'
                f'  basepath: "{custom_files}"\n'
            )
            r_in = fx.run('install')
            self.assertEqual(r_in.returncode, 0, r_in.stdout + r_in.stderr)
            self.assertEqual(inter1.stat().st_mode & 0o777, 0o755)
            self.assertEqual(inter2.stat().st_mode & 0o777, 0o755)
            self.assertEqual(custom_files.stat().st_mode & 0o777, 0o750)

            receipt = fx.root / 'etc/vikunja/.af-created-intermediate-dirs'
            self.assertTrue(receipt.is_file())
            self.assertEqual(receipt.stat().st_mode & 0o777, 0o600)
            lines = receipt.read_text().splitlines()
            self.assertEqual(lines, [str(inter1), str(inter2)])

            r_rm = fx.run('remove', DELETE_DATA='true')
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            self.assertIn(f'run-created intermediate directory {inter1}', r_rm.stdout)
            self.assertIn(f'run-created intermediate directory {inter2}', r_rm.stdout)
            self.assertIn(f'custom files.basepath={custom_files}', r_rm.stdout)
            self.assertTrue(inter1.is_dir())
            self.assertTrue(inter2.is_dir())
            self.assertTrue(custom_files.is_dir())
            self.assertFalse((fx.root / 'etc/vikunja').exists())
        finally:
            fx.close()

        # Round 9 item 3 & 4 assertions: receipt is written AFTER commit_app_versions + write_lock 9>&-
        # via dir_fd + os.replace(..., src_dir_fd=..., dst_dir_fd=...) and is non-fatal on failure.
        installer_src = (ROOT / 'packages/package/install/installpackage-vikunja').read_text()
        self.assertIn('write_lock "${PACKAGE_NAME}" 9>&-', installer_src)
        idx_commit = installer_src.index('commit_app_versions')
        idx_lock = installer_src.index('write_lock "${PACKAGE_NAME}" 9>&-')
        idx_receipt = installer_src.index('/etc/vikunja/.af-created-intermediate-dirs')
        self.assertLess(idx_commit, idx_lock)
        self.assertLess(idx_lock, idx_receipt)
        receipt_block = installer_src[idx_receipt:]
        self.assertIn('src_dir_fd=cur_fd, dst_dir_fd=cur_fd', receipt_block)
        self.assertNotIn('tempfile.mkstemp', receipt_block)

        # Non-fatal receipt write failure: pre-planted symlink at .af-created-intermediate-dirs
        # must warn, leave decoy untouched, and NOT fail or roll back the committed install.
        fx_warn = VikunjaFixture()
        try:
            (fx_warn.root / 'srv').mkdir(mode=0o755, exist_ok=True)
            inter_dir = fx_warn.root / 'srv/vk-inter-nonfatal'
            custom_files = inter_dir / 'files'
            decoy = fx_warn.root / 'tmp/decoy-receipt-target.txt'
            decoy.write_text('untouched-decoy\n')
            etc_dir = fx_warn.root / 'etc/vikunja'
            etc_dir.mkdir(parents=True, exist_ok=True)
            (etc_dir / '.af-created-intermediate-dirs').symlink_to(decoy)
            (etc_dir / 'config.yml').write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('a' * 64) + '"\n'
                f'  rootpath: "{fx_warn.root}/var/lib/vikunja"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{fx_warn.root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n'
                f'  basepath: "{custom_files}"\n'
            )
            r_in = fx_warn.run('install')
            self.assertEqual(r_in.returncode, 0, r_in.stdout + r_in.stderr)
            self.assertTrue((fx_warn.root / 'install/.vikunja.lock').exists())
            self.assertEqual((fx_warn.root / 'opt/vikunja/.af-version').read_text().strip(), '2.8.0')
            self.assertIn('Could not record run-created intermediate directories', r_in.stderr)
            self.assertEqual(decoy.read_text(), 'untouched-decoy\n')
        finally:
            fx_warn.close()

        # Symlinked .af-created-intermediate-dirs must not be followed by the remover
        fx_sym = VikunjaFixture()
        try:
            decoy = fx_sym.root / 'tmp/decoy-inter.txt'
            decoy.write_text('/srv/secret-decoy-intermediate\n')
            etc_dir = fx_sym.root / 'etc/vikunja'
            etc_dir.mkdir(parents=True, exist_ok=True)
            (etc_dir / '.af-created-intermediate-dirs').symlink_to(decoy)
            r_rm = fx_sym.run('remove', DELETE_DATA='true')
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            self.assertNotIn('/srv/secret-decoy-intermediate', r_rm.stdout)
            self.assertTrue(decoy.is_file())
        finally:
            fx_sym.close()

    def test_round7_non_wal_preflight_sqlite_copies_from_verified_fd(self):
        # Round 7 item 5 (Opus N2): non-WAL preflight SQLite inspection copies from the verified
        # O_NOFOLLOW fd into a private 0700 scratch dir rather than reopening the live DB by path
        # as root (and never passes /proc/self/fd/N to SQLite).
        installer_src = (ROOT / 'packages/package/install/installpackage-vikunja').read_text()
        non_comment_src = '\n'.join(
            ln for ln in installer_src.splitlines() if not ln.lstrip().startswith('#')
        )
        self.assertNotIn('immutable=1', non_comment_src)
        self.assertNotIn('/proc/self/fd', non_comment_src)

        fx = VikunjaFixture()
        try:
            # Pre-seed a non-WAL SQLite DB BEFORE user vikunja exists (forces root preflight fallback)
            db_dir = fx.root / 'var/lib/vikunja'
            db_dir.mkdir(parents=True, exist_ok=True)
            db_path = db_dir / 'vikunja.db'
            conn = sqlite3.connect(str(db_path))
            conn.execute('PRAGMA journal_mode=DELETE')
            conn.execute('CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT UNIQUE NOT NULL, email TEXT NOT NULL, password TEXT NOT NULL)')
            conn.execute("INSERT INTO users(username, email, password) VALUES ('existingadmin', 'existing@example.test', 'hash')")
            conn.commit()
            conn.close()
            self.assertFalse((db_dir / 'vikunja.db-wal').exists())

            # Make DB directory read-only during preflight check? No — install later writes to it;
            # confirm install detects the existing user via the fd-copy fallback (so does NOT re-seed)
            # and leaves zero af-vikunja-dbstat-* scratch dirs behind.
            r = fx.run('install', MASTER_USER='newadmin', MASTER_PASS='unused-pass-123')
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            users = fx.vikunja_users()
            self.assertEqual(users, {'existingadmin': ('existing@example.test', 'hash')})
            self.assertFalse(list((fx.root / 'tmp/scratch').glob('af-vikunja-dbstat-*')))
        finally:
            fx.close()

    def test_round9_sigterm_during_stage_app_archive_restarts_active_service(self):
        # Round 9 item 1 (L1): SIGTERM delivered inside stage_app_archive after its trap swap
        # and before its own stop_systemd_unit must restart a previously active af-vikunja
        # (via AF_ARCHIVE_PRESTOPPED=true) and leave the previous release intact; when af-vikunja
        # was inactive before the update, SIGTERM must NOT start it.
        real_mv = shutil.which('mv', path='/usr/bin:/bin')
        self.assertIsNotNone(real_mv)

        # Sub-case A: active af-vikunja receives SIGTERM during stage_app_archive -> restarted.
        fx = VikunjaFixture()
        try:
            r1 = fx.run('install', TEST_VERSION='2.7.1')
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            self.assertTrue((fx.root / 'systemd-state/af-vikunja.active').exists())
            self.assertEqual((fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')

            mock_mv = fx.root / 'mock-bin/mv'
            mock_mv.write_text(
                '#!/usr/bin/python3\n'
                'import os, signal, sys\n'
                'args = sys.argv[1:]\n'
                'if "-T" in args and any(a.endswith("/release/prepared") for a in args):\n'
                '    os.kill(os.getppid(), signal.SIGTERM)\n'
                '    sys.exit(0)\n'
                f'os.execv({real_mv!r}, [{real_mv!r}, *args])\n'
            )
            mock_mv.chmod(0o755)

            r_sig = fx.run('update', TEST_VERSION='2.8.0')
            self.assertEqual(r_sig.returncode, 143, r_sig.stdout + r_sig.stderr)
            self.assertTrue(
                (fx.root / 'systemd-state/af-vikunja.active').exists(),
                'Active af-vikunja was left stopped after SIGTERM during stage_app_archive',
            )
            self.assertEqual((fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
            self.assertTrue((fx.root / 'opt/vikunja/vikunja').is_file())
            self.assertFalse(list((fx.root / 'opt').glob('vikunja.af-backup.*/.af-archive-pending')))
            self.assertFalse(list((fx.root / 'tmp/scratch').glob('vikunja-work-*')))
        finally:
            fx.close()

        # Sub-case B: inactive af-vikunja receives SIGTERM during stage_app_archive -> stays stopped.
        fx_inact = VikunjaFixture()
        try:
            r1 = fx_inact.run('install', TEST_VERSION='2.7.1')
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            (fx_inact.root / 'systemd-state/af-vikunja.active').unlink()

            mock_mv = fx_inact.root / 'mock-bin/mv'
            mock_mv.write_text(
                '#!/usr/bin/python3\n'
                'import os, signal, sys\n'
                'args = sys.argv[1:]\n'
                'if "-T" in args and any(a.endswith("/release/prepared") for a in args):\n'
                '    os.kill(os.getppid(), signal.SIGTERM)\n'
                '    sys.exit(0)\n'
                f'os.execv({real_mv!r}, [{real_mv!r}, *args])\n'
            )
            mock_mv.chmod(0o755)

            r_sig = fx_inact.run('update', TEST_VERSION='2.8.0')
            self.assertEqual(r_sig.returncode, 143, r_sig.stdout + r_sig.stderr)
            self.assertFalse(
                (fx_inact.root / 'systemd-state/af-vikunja.active').exists(),
                'Previously inactive af-vikunja must NOT be started on SIGTERM during stage_app_archive',
            )
            self.assertEqual((fx_inact.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
            self.assertFalse(list((fx_inact.root / 'opt').glob('vikunja.af-backup.*/.af-archive-pending')))
            self.assertFalse(list((fx_inact.root / 'tmp/scratch').glob('vikunja-work-*')))
        finally:
            fx_inact.close()

    def test_round9b_sigterm_during_pre_stage_stop_restarts_active_service(self):
        # Lead r9 (audit L1): a signal delivered while the pre-stage stop_systemd_unit is
        # stopping an active af-vikunja must still restart it (the flag is set before the stop).
        fx = VikunjaFixture()
        try:
            r1 = fx.run('install', TEST_VERSION='2.7.1')
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            self.assertTrue((fx.root / 'systemd-state/af-vikunja.active').exists())
            orig_dir = fx.root / 'mock-bin-orig'
            orig_dir.mkdir()
            orig = orig_dir / 'systemctl'
            shutil.copy2(fx.root / 'mock-bin/systemctl', orig)
            marker = fx.root / 'stop-signalled'
            (fx.root / 'mock-bin/systemctl').write_text(
                '#!/usr/bin/python3\n'
                'import os, pathlib, signal, sys\n'
                'args = sys.argv[1:]\n'
                f'marker = pathlib.Path({str(marker)!r})\n'
                'units = [a for a in args[1:] if not a.startswith("-")]\n'
                'if args[:1] == ["stop"] and units and units[0].startswith("af-vikunja") and not marker.exists():\n'
                '    marker.touch()\n'
                f'    pathlib.Path({str(fx.root / "systemd-state/af-vikunja.active")!r}).unlink(missing_ok=True)\n'
                '    os.kill(os.getppid(), signal.SIGTERM)\n'
                '    sys.exit(0)\n'
                f'os.execv({str(orig)!r}, [{str(orig)!r}, *args])\n'
            )
            r_sig = fx.run('update', TEST_VERSION='2.8.0')
            self.assertTrue(marker.exists(), 'the mocked stop was never reached')
            self.assertEqual(r_sig.returncode, 143, r_sig.stdout + r_sig.stderr)
            self.assertTrue(
                (fx.root / 'systemd-state/af-vikunja.active').exists(),
                'Active af-vikunja was left stopped after SIGTERM during the pre-stage stop',
            )
            self.assertEqual((fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
        finally:
            fx.close()

    def test_round9_rollback_rmdir_nonempty_warns_without_incomplete_rollback(self):
        # Round 9 item 2 (Opus L2): a run-created directory made non-empty before rollback
        # causes vikunja_rmdir_empty_nofollow to report it; vikunja_rollback_extras must warn
        # with the leftover path and keep ok=true so rollback completes and restarts af-vikunja.
        fx = VikunjaFixture()
        try:
            r1 = fx.run('install', TEST_VERSION='2.7.1')
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            self.assertTrue((fx.root / 'systemd-state/af-vikunja.active').exists())

            (fx.root / 'srv').mkdir(mode=0o755, exist_ok=True)
            vk_parent = fx.root / 'srv/vk-r9-ne'
            vk_child = vk_parent / 'files'
            marker = vk_parent / 'keep.txt'
            cfg = fx.root / 'etc/vikunja/config.yml'
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('b' * 64) + '"\n'
                f'  rootpath: "{vk_parent}"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "{fx.root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n'
                f'  basepath: "{vk_child}"\n'
            )
            r_fail = fx.run(
                'update',
                TEST_VERSION='2.8.0',
                TEST_FAIL_CHOWN_TARGET=str(vk_child),
                TEST_FAIL_CHOWN_TOUCH_FILE=str(marker),
            )
            self.assertNotEqual(r_fail.returncode, 0)
            combined = r_fail.stdout + r_fail.stderr
            self.assertNotIn('incomplete_rollback', combined)
            self.assertNotIn('incomplete-rollback', combined)
            self.assertIn('[WARN]', r_fail.stderr)
            self.assertIn(str(vk_parent), r_fail.stderr)
            self.assertFalse(list((fx.root / 'opt').glob('vikunja.af-backup.*/.af-archive-pending')))
            self.assertTrue(
                (fx.root / 'systemd-state/af-vikunja.active').exists(),
                'af-vikunja must be restarted after complete rollback even when a run-created dir is non-empty',
            )
            self.assertEqual((fx.root / 'opt/vikunja/.af-version').read_text().strip(), '2.7.1')
            self.assertFalse(vk_child.exists())
            self.assertTrue(vk_parent.is_dir())
            self.assertTrue(marker.is_file())
        finally:
            fx.close()

    def test_round9_cleanup_restart_warning_and_ambient_release_json_file(self):
        # Round 9 item 5 (Opus N2): cleanup restart failure logs a warning instead of silent || true.
        fx_warn = VikunjaFixture()
        try:
            r1 = fx_warn.run('install', TEST_VERSION='2.7.1')
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            outside = fx_warn.root / 'tmp/r9-outside'
            outside.mkdir(parents=True, exist_ok=True)
            r_fail = fx_warn.run(
                'update',
                TEST_VERSION='2.8.0',
                TEST_FAILURE='restart',
                TEST_PLANT_SYMLINK_SPEC=f"{fx_warn.root / 'var/lib/vikunja/files'}->{outside}",
            )
            self.assertNotEqual(r_fail.returncode, 0)
            self.assertIn(
                'Could not restart af-vikunja; start it manually with: systemctl start af-vikunja',
                r_fail.stderr,
            )
        finally:
            fx_warn.close()

        # Round 9 item 6 (Gemini L3): ambient RELEASE_JSON_FILE / AF_RELEASE_JSON_FILE in caller env
        # must not override or poison checksum verification.
        fx_rel = VikunjaFixture()
        try:
            poison = fx_rel.root / 'tmp/poison-release.json'
            poison.write_text(json.dumps({
                'tag_name': 'v2.8.0',
                'assets': [{
                    'name': 'vikunja-v2.8.0-linux-amd64-full.zip',
                    'browser_download_url': 'https://github.com/go-vikunja/vikunja/releases/download/v2.8.0/vikunja-v2.8.0-linux-amd64-full.zip',
                    'digest': 'sha256:' + ('0' * 64),
                }],
            }))
            r_ok = fx_rel.run(
                'install',
                RELEASE_JSON_FILE=str(poison),
                AF_RELEASE_JSON_FILE=str(poison),
            )
            self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
            self.assertTrue((fx_rel.root / 'install/.vikunja.lock').exists())
        finally:
            fx_rel.close()

    def test_round9_external_db_wrapped_long_username_and_remover_double_slash(self):
        # Round 9 item 9 (Gemini N3): vikunja user list tablewriter wrapping usernames > 30 chars
        # across continuation rows must still be matched accurately on external DBs.
        fx_wrap = VikunjaFixture()
        try:
            long_user = 'very_long_operator_username_for_vikunja_extdb'
            self.assertGreater(len(long_user), 30)
            (fx_wrap.root / 'external-users.json').write_text('[]')
            cfg = fx_wrap.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                '  interface: "127.0.0.1:8404"\n'
                '  secret: "' + ('c' * 64) + '"\n'
                f'  rootpath: "{fx_wrap.root}/var/lib/vikunja"\n'
                'database:\n'
                '  type: "postgres"\n'
                '  host: "127.0.0.1:5432"\n'
                '  database: "vikunja_wrap"\n'
                '  user: "vikunja"\n'
                '  password: "pg-wrap-password"\n'
            )
            r_in = fx_wrap.run(
                'install',
                MASTER_USER=long_user,
                MASTER_PASS='wrap-test-pass-123',
                TEST_WRAP_USER_LIST='1',
            )
            self.assertEqual(r_in.returncode, 0, r_in.stdout + r_in.stderr)
            self.assertTrue((fx_wrap.root / 'install/.vikunja.lock').exists())
            ext_users = json.loads((fx_wrap.root / 'external-users.json').read_text())
            self.assertEqual([u['username'] for u in ext_users], [long_user])
        finally:
            fx_wrap.close()

        # Round 9 item 10 (Gemini N2): removepackage-vikunja normalizes leading '//' in
        # is_under_managed_state so '//var/lib/vikunja/files' is not misreported as outside state.
        fx_rm = VikunjaFixture()
        try:
            cfg = fx_rm.root / 'etc/vikunja/config.yml'
            cfg.parent.mkdir(parents=True, exist_ok=True)
            cfg.write_text(
                'service:\n'
                f'  rootpath: "/{fx_rm.root}/srv/vikunja-dbl-slash"\n'
                'database:\n'
                '  type: "sqlite"\n'
                f'  path: "/{fx_rm.root}/var/lib/vikunja/vikunja.db"\n'
                'files:\n'
                f'  basepath: "/{fx_rm.root}/var/lib/vikunja/files"\n'
            )
            r_rm = fx_rm.run('remove', DELETE_DATA='true')
            self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
            self.assertNotIn('custom files.basepath=', r_rm.stdout)
            self.assertNotIn('custom SQLite database.path=', r_rm.stdout)
            self.assertIn(f'custom service.rootpath={fx_rm.root}/srv/vikunja-dbl-slash', r_rm.stdout)
        finally:
            fx_rm.close()


class VikunjaCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "vikunja")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == '__main__':
    unittest.main()
