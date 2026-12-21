#!/usr/bin/env python3
"""Isolated unit tests for PhotoPrism native installer and remover scripts."""
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import unittest
import urllib.parse

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture


MOCK_HOST_BIN = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT_DIR = Path('__TEST_ROOT__')
REAL_PYTHON3 = '__REAL_PYTHON3__'
ENV_SNAPSHOT = ROOT_DIR / '.af-test-env.json'
SNAP = json.loads(ENV_SNAPSHOT.read_text()) if ENV_SNAPSHOT.exists() else {}

def test_env(key, default=''):
    return os.environ.get(key, SNAP.get(key, default))

cmd = Path(sys.argv[0]).name
args = sys.argv[1:]
failure = test_env('TEST_FAILURE', '')
version = test_env('TEST_VERSION', '261007-65faaae5d')
arch = test_env('TEST_ARCH', 'amd64')

if cmd == 'python3':
    os.execv(REAL_PYTHON3, [REAL_PYTHON3, *args])

with (ROOT_DIR / 'commands.jsonl').open('a') as log:
    log.write(json.dumps([cmd, *args]) + '\n')

if cmd in ('apt-get', 'chown', 'useradd', 'usermod', 'userdel', 'groupdel', 'flock', 'sleep'):
    if cmd == 'apt-get' and any(a.startswith('libvips42t64') for a in args) and test_env('TEST_NO_VIPS_T64') == '1':
        sys.exit(100)
    if cmd == 'useradd':
        (ROOT_DIR / 'users' / args[-1]).parent.mkdir(parents=True, exist_ok=True)
        (ROOT_DIR / 'users' / args[-1]).touch()
    elif cmd == 'userdel':
        (ROOT_DIR / 'users' / args[-1]).unlink(missing_ok=True)
elif cmd == 'apt-cache':
    if args and args[0] == 'policy' and len(args) >= 2:
        raw_pkg = args[1]
        base_pkg = raw_pkg.split(':', 1)[0]
        vips_ver = test_env('TEST_VIPS_VERSION', '8.16.1-1')
        no_t64 = test_env('TEST_NO_VIPS_T64') == '1'
        if base_pkg == 'libvips42t64' and no_t64:
            sys.stderr.write(f'N: Unable to locate package {raw_pkg}\n')
            sys.exit(0)
        if base_pkg in ('libvips42t64', 'libvips42'):
            inst_ver = test_env('TEST_VIPS_INSTALLED', '(none)') or '(none)'
            cand_ver = vips_ver if vips_ver else '(none)'
            print(f'{base_pkg}:')
            print(f'  Installed: {inst_ver}')
            print(f'  Candidate: {cand_ver}')
            sys.exit(0)
    sys.exit(0)
elif cmd == 'stat':
    if test_env('TEST_STAT_SPLIT_DEV') == '1' and len(args) >= 3 and args[0] == '-c' and args[1] == '%d':
        target = args[2]
        scratch_root = test_env('TEST_SCRATCH_ROOT', str(ROOT_DIR / 'var/tmp/af-scratch-0700'))
        if target == scratch_root or target.startswith(scratch_root + '/'):
            print('100')
            sys.exit(0)
        print('200')
        sys.exit(0)
    real_stat = '/usr/bin/stat' if os.path.exists('/usr/bin/stat') else '/bin/stat'
    os.execv(real_stat, [real_stat, *args])
elif cmd == 'df':
    target = next((a for a in reversed(args) if not a.startswith('-')), '/')
    scratch_root = test_env('TEST_SCRATCH_ROOT', str(ROOT_DIR / 'var/tmp/af-scratch-0700'))
    is_scratch = target == scratch_root or target.startswith(scratch_root + '/')
    custom_avail = ''
    if test_env('TEST_LOW_DISK') == '1':
        custom_avail = '1024'
    elif is_scratch and test_env('TEST_DF_SCRATCH_AVAIL_KB'):
        custom_avail = test_env('TEST_DF_SCRATCH_AVAIL_KB')
    elif (not is_scratch) and test_env('TEST_DF_OPT_AVAIL_KB'):
        custom_avail = test_env('TEST_DF_OPT_AVAIL_KB')
    elif test_env('TEST_DF_AVAIL_KB'):
        custom_avail = test_env('TEST_DF_AVAIL_KB')
    if custom_avail:
        if any('T' in a for a in args if a.startswith('-')):
            print('Filesystem Type 1024-blocks Used Available Capacity Mounted on')
            print(f'/dev/sda1 ext4 10485760 1024 {custom_avail} 10% /')
            sys.exit(0)
        if any('i' in a for a in args if a.startswith('-')):
            print('Filesystem Inodes IUsed IFree IUse% Mounted on')
            print('/dev/sda1 65536 100 65436 1% /')
            sys.exit(0)
        print('Filesystem 1024-blocks Used Available Capacity Mounted on')
        print(f'/dev/sda1 10485760 1024 {custom_avail} 10% /')
        sys.exit(0)
    real_df = '/usr/bin/df' if os.path.exists('/usr/bin/df') else '/bin/df'
    os.execv(real_df, [real_df, *args])
elif cmd == 'ldd':
    out = test_env('TEST_LDD_OUTPUT', '')
    if out:
        print(out)
    rc = int(test_env('TEST_LDD_RC', '0') or '0')
    sys.exit(rc)
elif cmd == 'ss':
    rc = int(test_env('TEST_SS_RC', '0') or '0')
    if rc != 0:
        sys.exit(rc)
    filt = args[-1] if args else ''
    is_2342 = ':2342' in filt
    app_port = os.environ.get('AF_APP_PORT', os.environ.get('AETHERFLOW_APP_PORT', '8406'))
    if is_2342 and app_port != '2342':
        out_2342 = test_env('TEST_SS_PORT_2342_OUTPUT', '')
        if out_2342:
            print(out_2342)
        sys.exit(0)
    custom_out = test_env('TEST_SS_OUTPUT', '')
    if custom_out:
        print(custom_out)
        sys.exit(0)
    bind_host = os.environ.get('AF_BIND_ADDRESS', '127.0.0.1').strip('[]')
    addr = f'[{bind_host}]:{app_port}' if ':' in bind_host else f'{bind_host}:{app_port}'
    print(f'LISTEN 0 4096 {addr} 0.0.0.0:* users:(("photoprism",pid=4321,fd=7))')
    sys.exit(0)
elif cmd == 'id':
    user = args[-1] if args else ''
    if (ROOT_DIR / 'users' / user).exists():
        print('999')
        sys.exit(0)
    sys.exit(1)
elif cmd == 'getent':
    db = args[0] if len(args) >= 2 else ''
    name = args[1] if len(args) >= 2 else ''
    gpu_groups = {g.strip() for g in test_env('TEST_GPU_GROUPS', 'render,video').split(',') if g.strip()}
    if db == 'group' and name in gpu_groups:
        print(f'{name}:x:44:')
        sys.exit(0)
    if db in ('passwd', 'group') and (ROOT_DIR / 'users' / name).exists():
        print(f'{name}:x:999:999::/var/lib/{name}:/usr/sbin/nologin')
        sys.exit(0)
    sys.exit(2)
elif cmd == 'dpkg':
    if '--print-architecture' in args:
        print(arch)
    elif '--compare-versions' in args:
        if os.path.exists('/usr/bin/dpkg'):
            sys.exit(subprocess.run(['/usr/bin/dpkg', *args]).returncode)
        sys.path.insert(0, '__AF_TESTS_DIR__')
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    else:
        sys.exit(0)
elif cmd == 'dpkg-query':
    raw_pkg = args[-1] if args else ''
    base_pkg = raw_pkg.split(':', 1)[0]
    has_arch = ':' in raw_pkg
    vips_ver = test_env('TEST_VIPS_VERSION', '8.16.1-1')
    no_t64 = test_env('TEST_NO_VIPS_T64') == '1'
    if base_pkg == 'libvips42t64' and no_t64:
        sys.exit(1)
    if base_pkg in ('libvips42t64', 'libvips42'):
        if not vips_ver:
            sys.exit(1)
        prefix = 'installed ' if any('db:Status-Status' in a for a in args) else ''
        if (test_env('TEST_VIPS_MULTIARCH') == '1' and not has_arch) or test_env('TEST_VIPS_MULTILINE_FORCE') == '1':
            print(prefix + vips_ver)
            print(prefix + vips_ver)
        else:
            print(prefix + vips_ver)
        sys.exit(0)
    sys.exit(1)
elif cmd == 'install':
    cleaned = []
    idx = 0
    while idx < len(args):
        if args[idx] in ('-o', '-g'):
            idx += 2
        else:
            cleaned.append(args[idx])
            idx += 1
    os.execv('/usr/bin/install', ['/usr/bin/install', *cleaned])
elif cmd == 'openssl':
    if 'rand' in args:
        n = int(args[-1])
        seed = test_env('TEST_RAND_HEX_BYTE', 'cd')
        print((seed * n)[: n * 2])
    else:
        sys.exit(0)
elif cmd == 'runuser':
    # Simulate unprivileged 'photoprism' reachability checks against 0700 root scratch root
    # and 0600 root-only photoprism.env, verify root secrets and disallowed env vars were not
    # leaked into the child environment, and verify lock fd 9 was closed before execve.
    for forbidden_var in ('MASTER_PASS', 'AF_CONFIG_PASS', 'LD_PRELOAD', 'LD_LIBRARY_PATH', 'BASH_ENV'):
        if forbidden_var in os.environ:
            sys.stderr.write(f'runuser mock error: forbidden env leaked: {forbidden_var}\n')
            sys.exit(97)
    try:
        os.fstat(9)
    except OSError:
        pass
    else:
        sys.stderr.write('runuser mock error: inherited lock fd 9 leaked into child process\n')
        sys.exit(96)

    cur_umask = os.umask(0o077)
    os.umask(cur_umask)
    with (ROOT_DIR / 'runuser-inspect.jsonl').open('a') as rf:
        rf.write(json.dumps({
            'cwd': os.getcwd(),
            'umask': cur_umask,
            'path': os.environ.get('PATH', ''),
            'env_keys': sorted(os.environ.keys()),
        }) + '\n')

    scratch_root = Path(test_env('TEST_SCRATCH_ROOT', str(ROOT_DIR / 'var/tmp/af-scratch-0700'))).resolve()
    env_file = (ROOT_DIR / 'etc/photoprism/photoprism.env').resolve()
    inner = args[args.index('--') + 1:]

    def assert_reachable(val, label):
        if not val or val == '/dev/null':
            return
        if not val.startswith('/'):
            return
        p = Path(val.split('?', 1)[0])
        try:
            rp = p.resolve()
        except OSError:
            rp = p
        if rp == scratch_root or str(rp).startswith(str(scratch_root) + '/'):
            sys.stderr.write(f'runuser mock EACCES: child cannot traverse 0700 root scratch dir via {label}={val}\n')
            sys.exit(98)
        if rp == env_file:
            sys.stderr.write(f'runuser mock EACCES: child cannot read 0600 root-only env file via {label}={val}\n')
            sys.exit(99)

    for idx, arg in enumerate(inner):
        assert_reachable(arg, f'argv[{idx}]')
    for k, v in os.environ.items():
        if k.startswith('PHOTOPRISM_') and ('PATH' in k or 'FILE' in k or 'YAML' in k or 'DSN' in k):
            assert_reachable(v.removeprefix('file:'), f'env[{k}]')

    if inner and inner[0] == 'python3':
        inner = [REAL_PYTHON3, *inner[1:]]
    env = dict(os.environ)
    env['PATH'] = f"{ROOT_DIR / 'mock-bin'}:{env.get('PATH', '/usr/bin:/bin')}"
    res = subprocess.run(inner, env=env)
    sys.exit(res.returncode)
elif cmd == 'systemctl':
    op = args[0] if args else ''
    _unit_args = []
    _skip_next = False
    for a in args[1:]:
        if _skip_next:
            _skip_next = False
            continue
        if a in ('-p', '--property'):
            _skip_next = True
            continue
        if not a.startswith('-'):
            _unit_args.append(a)
    units = [a if a.endswith(('.service', '.timer', '.socket')) else f'{a}.service' for a in _unit_args]
    if op == 'enable':
        for u in units:
            (ROOT_DIR / f'enabled-{u}').touch()
    elif op == 'disable':
        for u in units:
            (ROOT_DIR / f'enabled-{u}').unlink(missing_ok=True)
            if '--now' in args:
                (ROOT_DIR / f'active-{u}').unlink(missing_ok=True)
    elif op == 'stop':
        for u in units:
            (ROOT_DIR / f'active-{u}').unlink(missing_ok=True)
    elif op in ('start', 'restart'):
        if op == 'restart' and failure == 'restart' and not (ROOT_DIR / 'restart-failed-once').exists():
            (ROOT_DIR / 'restart-failed-once').touch()
            sys.exit(1)
        for u in units:
            (ROOT_DIR / f'active-{u}').touch()
    elif op == 'is-active':
        active = all((ROOT_DIR / f'active-{u}').exists() for u in units)
        if '--quiet' not in args and '-q' not in args:
            print('active' if active else 'inactive')
        sys.exit(0 if active else 3)
    elif op == 'is-enabled':
        enabled = all((ROOT_DIR / f'enabled-{u}').exists() for u in units)
        sys.exit(0 if enabled else 1)
    elif op == 'show':
        active = all((ROOT_DIR / f'active-{u}').exists() for u in units)
        print(f"LoadState=loaded\nActiveState={'active' if active else 'inactive'}\nMainPID={4321 if active else 0}\nUnitFileState=enabled")
    elif op == 'daemon-reload':
        pass
elif cmd == 'curl':
    for i, a in enumerate(args):
        if a in ('-K', '--config') and i + 1 < len(args) and args[i + 1] == '-':
            sys.stdin.read()
        elif a in ('-K-', '--config=-'):
            sys.stdin.read()
    url = next((a for a in args if a.startswith('http://') or a.startswith('https://')), '')
    out_path = None
    for opt in ('-o', '--output'):
        if opt in args:
            out_path = args[args.index(opt) + 1]
    if url.startswith('https://api.github.com/repos/photoprism/photoprism/releases'):
        if '/releases/tags/' in url:
            req_tag = url.split('/releases/tags/', 1)[1]
            expected_tag = version
            if req_tag not in (expected_tag, f'v{expected_tag}', expected_tag.lstrip('vV')):
                sys.exit(22)
        tarball = ROOT_DIR / f'photoprism-{version}-{arch}.tar.gz'
        if not tarball.exists():
            tarball = ROOT_DIR / 'release.tar.gz'
        asset_name = f'photoprism_{version}-linux-{arch}.tar.gz'
        asset = {
            'name': asset_name,
            'browser_download_url': f'https://github.com/photoprism/photoprism/releases/download/{version}/{asset_name}',
        }
        if failure == 'checksum-mismatch':
            asset['digest'] = 'sha256:' + ('0' * 64)
        elif failure != 'missing-digest':
            asset['digest'] = 'sha256:' + hashlib.sha256(tarball.read_bytes()).hexdigest()
        payload = {'tag_name': version, 'assets': [asset]}
        if test_env('TEST_LARGE_RELEASE_JSON') == '1':
            payload['body'] = 'Release notes padding ' + ('x' * 150000)
        print(json.dumps(payload))
    elif url.startswith('https://github.com/photoprism/photoprism/releases/download/'):
        if out_path is None:
            sys.exit(22)
        bare = url.split('?', 1)[0]
        if bare.endswith(('.sha256', '.sha256sum', 'checksums.txt', 'sha256sums.txt', 'SHA256SUMS', 'SHA256SUMS.txt')):
            sys.exit(22)
        tarball = ROOT_DIR / f'photoprism-{version}-{arch}.tar.gz'
        if not tarball.exists():
            tarball = ROOT_DIR / 'release.tar.gz'
        Path(out_path).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(tarball, out_path)
    elif '/api/v1/status' in url:
        with (ROOT_DIR / 'readiness-urls.log').open('a') as rf:
            rf.write(url + '\n')
        if failure == 'readiness':
            sys.exit(22)
        print(json.dumps({'status': 'operational'}))
    else:
        sys.exit(22)
else:
    sys.exit(0)
'''


FAKE_PHOTOPRISM_BIN = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import sys

ROOT_DIR = Path('__TEST_ROOT__')
VERSION_TAG = '__VERSION_TAG__'
ENV_SNAPSHOT = ROOT_DIR / '.af-test-env.json'
SNAP = json.loads(ENV_SNAPSHOT.read_text()) if ENV_SNAPSHOT.exists() else {}
failure = os.environ.get('TEST_FAILURE', SNAP.get('TEST_FAILURE', ''))

args = sys.argv[1:]
defaults_yaml = os.environ.get('PHOTOPRISM_DEFAULTS_YAML', '')
i = 0
# Real PhotoPrism (urfave/cli) parses global flags ONLY before the subcommand.
while i < len(args) and args[i].startswith('-'):
    if args[i] == '--defaults-yaml' and i + 1 < len(args):
        defaults_yaml = args[i + 1]
        i += 2
    elif args[i].startswith('--defaults-yaml='):
        defaults_yaml = args[i].split('=', 1)[1]
        i += 1
    elif args[i] == '--version':
        break
    else:
        sys.stderr.write(f'unknown global flag: {args[i]}\n')
        sys.exit(2)
cmd_args = args[i:]

if cmd_args in (['version'], ['--version']):
    print(f'PhotoPrism {VERSION_TAG}-Linux-AMD64')
    sys.exit(0)

if cmd_args and cmd_args[0] == 'migrate' and len(cmd_args) > 1:
    sys.stderr.write(f'misplaced/unsupported flags after migrate subcommand: {cmd_args[1:]}\n')
    sys.exit(2)

if cmd_args == ['migrate']:
    # Faithfully model upstream defaults.yml precedence:
    # 1. PHOTOPRISM_DEFAULTS_YAML / --defaults-yaml is used ONLY if non-empty (fs.FileExistsNotEmpty).
    # 2. If empty/missing (including /dev/null), upstream falls back to ${ConfigPath}/defaults.{yml,yaml}
    #    (where ConfigPath is PHOTOPRISM_CONFIG_PATH, else ${STORAGE_PATH}/settings if exists, else ${STORAGE_PATH}/config),
    #    and legacy /etc/photoprism/defaults.{yml,yaml}.
    # 3. PHOTOPRISM_ADMIN_PASSWORD env overrides defaults.yml.
    # 4. PHOTOPRISM_ADMIN_PASSWORD_FILE is only read if AdminPassword is still empty.
    storage = Path(os.environ['PHOTOPRISM_STORAGE_PATH'])
    storage.mkdir(parents=True, exist_ok=True)
    cfg_dir_env = os.environ.get('PHOTOPRISM_CONFIG_PATH', '').strip()
    if cfg_dir_env:
        cfg_dir = Path(cfg_dir_env)
    elif (storage / 'settings').exists():
        cfg_dir = storage / 'settings'
    else:
        cfg_dir = storage / 'config'

    def is_non_empty_file(p_str):
        if not p_str:
            return False
        p = Path(p_str)
        return p.exists() and not p.is_dir() and p.stat().st_size > 0

    loaded_defaults = ''
    if is_non_empty_file(defaults_yaml):
        loaded_defaults = defaults_yaml
    else:
        for cand in (
            cfg_dir / 'defaults.yml',
            cfg_dir / 'defaults.yaml',
            ROOT_DIR / 'etc/photoprism/defaults.yml',
            ROOT_DIR / 'etc/photoprism/defaults.yaml',
        ):
            if is_non_empty_file(str(cand)):
                loaded_defaults = str(cand)
                break

    opt_admin_pw = ''
    if loaded_defaults:
        for line in Path(loaded_defaults).read_text().splitlines():
            s = line.strip()
            if s.startswith('AdminPassword:'):
                opt_admin_pw = s.split(':', 1)[1].strip().strip('"').strip("'")

    if os.environ.get('PHOTOPRISM_ADMIN_PASSWORD', ''):
        opt_admin_pw = os.environ['PHOTOPRISM_ADMIN_PASSWORD']
    elif not opt_admin_pw and os.environ.get('PHOTOPRISM_ADMIN_PASSWORD_FILE', ''):
        pf = Path(os.environ['PHOTOPRISM_ADMIN_PASSWORD_FILE'])
        if pf.exists():
            opt_admin_pw = pf.read_text()

    eff_pw = opt_admin_pw.strip()
    dsn = os.environ.get('PHOTOPRISM_DATABASE_DSN', '').strip()
    if dsn:
        if dsn.startswith('file:///'):
            cand = dsn[7:]
        else:
            cand = dsn.removeprefix('file:')
        cand = cand.split('?', 1)[0].strip()
        db_file = Path(cand) if os.path.isabs(cand) else (storage / cand)
    else:
        db_file = storage / 'index.db'
    db_file.parent.mkdir(parents=True, exist_ok=True)
    wal_file = Path(str(db_file) + '-wal')
    shm_file = Path(str(db_file) + '-shm')

    admin_user = (os.environ.get('PHOTOPRISM_ADMIN_USER', 'admin').strip().lower()) or 'admin'
    stored_admin_user = 'otheradmin' if failure == 'wrong-admin-user' else admin_user
    real_wal = os.environ.get('TEST_REAL_WAL', SNAP.get('TEST_REAL_WAL', '')) == '1'

    conn = sqlite3.connect(str(db_file))
    try:
        if real_wal:
            conn.execute('PRAGMA journal_mode=WAL')
        conn.execute(
            """
            CREATE TABLE IF NOT EXISTS auth_users (
                id INTEGER PRIMARY KEY,
                user_uid BLOB UNIQUE,
                user_name TEXT,
                super_admin INTEGER,
                can_login INTEGER,
                deleted_at TEXT
            )
            """
        )
        conn.execute(
            """
            CREATE TABLE IF NOT EXISTS passwords (
                uid BLOB PRIMARY KEY,
                hash BLOB
            )
            """
        )
        conn.execute(
            """
            CREATE TABLE IF NOT EXISTS af_schema_meta (
                id INTEGER PRIMARY KEY,
                version TEXT
            )
            """
        )
        conn.execute(
            'INSERT OR REPLACE INTO af_schema_meta (id, version) VALUES (1, ?)',
            (VERSION_TAG,),
        )
        existing_admin = conn.execute('SELECT user_uid FROM auth_users WHERE id = 1').fetchone()
        if existing_admin is None:
            admin_uid = 'u0000000000admin'
            conn.execute(
                'INSERT INTO auth_users (id, user_uid, user_name, super_admin, can_login, deleted_at) VALUES (1, ?, ?, 1, 1, NULL)',
                (admin_uid, stored_admin_user),
            )
        else:
            admin_uid = existing_admin[0]

        existing_pw = conn.execute('SELECT hash FROM passwords WHERE uid = ?', (admin_uid,)).fetchone()
        seeded_pw = False
        if existing_pw is None and failure != 'silent-no-password':
            if eff_pw and len(eff_pw.encode('utf-8')) <= 72:
                # Synthesize deterministic valid 60-char bcrypt format ($2a$12$ + 53 chars)
                digest53 = hashlib.sha256(eff_pw.encode('utf-8')).hexdigest()[:53]
                bcrypt_hash = '$2a$12$' + digest53
                conn.execute('INSERT INTO passwords (uid, hash) VALUES (?, ?)', (admin_uid, bcrypt_hash))
                seeded_pw = True
        conn.commit()
    finally:
        conn.close()

    if not real_wal:
        wal_file.write_text(f'wal-{VERSION_TAG}\n')
        shm_file.write_text(f'shm-{VERSION_TAG}\n')

    if os.environ.get('TEST_MIGRATE_NO_INIT_FILES', SNAP.get('TEST_MIGRATE_NO_INIT_FILES', '')) != '1':
        (storage / 'serial').write_text(f'{VERSION_TAG}\n')
        cache_dir = storage / 'cache'
        cache_dir.mkdir(parents=True, exist_ok=True)
        (cache_dir / '.ppignore').write_text('# PhotoPrism cache\n')

    _swap_rel = os.environ.get('TEST_MIGRATE_SYMLINK_DIR', SNAP.get('TEST_MIGRATE_SYMLINK_DIR', ''))
    _swap_target = os.environ.get('TEST_MIGRATE_SYMLINK_TARGET', SNAP.get('TEST_MIGRATE_SYMLINK_TARGET', ''))
    if _swap_rel and _swap_target:
        # Simulates the service user replacing a newly created (empty) directory with a symlink.
        _swap_path = storage / _swap_rel
        os.rmdir(_swap_path)
        os.symlink(_swap_target, _swap_path)

    _corrupt_mode = os.environ.get('TEST_MIGRATE_CORRUPT_CREATED_DIRS', SNAP.get('TEST_MIGRATE_CORRUPT_CREATED_DIRS', ''))
    if _corrupt_mode:
        for bak in sorted((ROOT_DIR / 'opt').glob('photoprism.af-backup.*')):
            if (bak / '.af-archive-pending').exists():
                rec_file = bak / 'created-dirs.txt'
                if rec_file.is_symlink() or rec_file.is_file():
                    rec_file.unlink()
                elif rec_file.is_dir():
                    import shutil as _shutil
                    _shutil.rmtree(rec_file)
                if _corrupt_mode == 'dir':
                    rec_file.mkdir()
                elif _corrupt_mode == 'symlink':
                    sym_target = Path(os.environ.get('TEST_MIGRATE_CORRUPT_TARGET', SNAP.get('TEST_MIGRATE_CORRUPT_TARGET', str(ROOT_DIR / 'srv/fake-created-dirs.txt'))))
                    sym_target.parent.mkdir(parents=True, exist_ok=True)
                    if not sym_target.exists():
                        sym_target.write_text(str(ROOT_DIR / 'srv/should-not-rmdir') + '\n')
                    rec_file.symlink_to(sym_target)

    record = {
        'version': VERSION_TAG,
        'admin_user': admin_user,
        'has_admin_password_env': bool(os.environ.get('PHOTOPRISM_ADMIN_PASSWORD', '')),
        'has_admin_password_file_env': bool(os.environ.get('PHOTOPRISM_ADMIN_PASSWORD_FILE', '')),
        'defaults_yaml': defaults_yaml,
        'defaults_yaml_loaded': loaded_defaults,
        'seeded_pw': seeded_pw,
        'effective_pw_sha256': hashlib.sha256(eff_pw.encode('utf-8')).hexdigest() if eff_pw else '',
        'http_host': os.environ.get('PHOTOPRISM_HTTP_HOST', ''),
        'http_port': os.environ.get('PHOTOPRISM_HTTP_PORT', ''),
        'site_url': os.environ.get('PHOTOPRISM_SITE_URL', ''),
        'originals_path': os.environ.get('PHOTOPRISM_ORIGINALS_PATH', ''),
        'storage_path': str(storage),
        'db_file': str(db_file),
        'has_auth_secret': bool(os.environ.get('PHOTOPRISM_AUTH_SECRET', '')),
    }
    with (ROOT_DIR / 'migrations.jsonl').open('a') as mf:
        mf.write(json.dumps(record) + '\n')

    if failure == 'migration':
        sys.exit(75)
    sys.exit(0)

sys.exit(0)
'''


def rewrite_paths(root: Path, text: str) -> str:
    prefixes = (
        "/usr/local", "/usr/bin", "/usr/sbin", "/usr/share", "/usr/lib",
        "/opt", "/var", "/etc", "/srv", "/mnt", "/install", "/tmp", "/run", "/home", "/root", "/data",
    )
    pattern = re.compile(
        r"(?<![\w/.-])(" + "|".join(re.escape(p) for p in prefixes) + r")(?=/|[^\w.-]|$)"
    )
    return pattern.sub(lambda m: str(root) + m.group(0), text)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires POSIX Bash")
class PhotoPrismInstallerTests(unittest.TestCase):
    def setUp(self):
        # Ensure deterministic 0644/0755 permissions for test-created fixtures even on hosts with umask 0002
        # (the installer under test still runs under common.sh's umask 077).
        old_umask = os.umask(0o022)
        self.addCleanup(os.umask, old_umask)
        self.temp = tempfile.TemporaryDirectory(prefix="af-photoprism-test-", dir="/var/tmp")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for rel in (
            "mock-bin",
            "opt/AetherFlow/packages",
            "etc/systemd/system",
            "var/log/aetherflow",
            "var/lib",
            "var/backups",
            "var/tmp/af-scratch-0700",
            "usr/local/bin",
            "run/lock",
            "install",
            "users",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        # Simulate af-runner's 0700 root-only scratch root
        self.scratch_root = self.root / "var/tmp/af-scratch-0700"
        self.scratch_root.chmod(0o700)

        source = read_common_sh_source()
        fn_names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        helpers = rewrite_paths(
            self.root,
            common_functions(*(n for n in fn_names if n != "seed_jellyfin_master_user")),
        )
        overrides = r'''
set -euo pipefail
umask 077
MASTER_USER="${MASTER_USER:-admin}"
MASTER_PASS="${MASTER_PASS:-SuperSecretPhotoPass99!}"
LOCK_DIR="__ROOT__/install"
AF_TEST_DISABLE_DETACHED_HELPERS=1
AF_CERTBOT_SYNC_BIN="__ROOT__/usr/local/bin/af-certbot-sync"
export MASTER_USER MASTER_PASS LOCK_DIR AF_TEST_DISABLE_DETACHED_HELPERS AF_CERTBOT_SYNC_BIN
require_root() { :; }
load_master_credentials() { :; }
get_base_domain() { printf '%s\n' "${TEST_BASE_DOMAIN:-}"; }
_af_orig_backup_configured_database="$(declare -f backup_configured_database)"
eval "${_af_orig_backup_configured_database/backup_configured_database/_af_real_backup_configured_database}"
backup_configured_database() {
    if [[ "${TEST_FAILURE:-}" == "db-backup" ]]; then
        return 73
    fi
    _af_real_backup_configured_database "$@"
}
'''.replace("__ROOT__", str(self.root))
        common_path = self.root / "opt/AetherFlow/packages/common.sh"
        common_path.write_text(helpers + overrides)

        mock_src = (
            MOCK_HOST_BIN
            .replace("__TEST_ROOT__", str(self.root))
            .replace("__REAL_PYTHON3__", sys.executable)
            .replace("__AF_TESTS_DIR__", str(ROOT / "tests"))
        )
        for name in (
            "apt-get", "apt-cache", "df", "stat", "chown", "useradd", "usermod", "userdel", "groupdel",
            "id", "getent", "dpkg", "dpkg-query", "install", "openssl", "runuser",
            "systemctl", "curl", "flock", "sleep", "ldd", "ss", "python3",
        ):
            bin_path = self.root / "mock-bin" / name
            bin_path.write_text(mock_src)
            bin_path.chmod(0o755)

        self.build_release_tarball("261007-65faaae5d", "amd64")
        self.build_release_tarball("261029-963b58c50", "amd64")

        self.base_env = {
            **os.environ,
            "PATH": f"{self.root / 'mock-bin'}:{os.environ['PATH']}",
            "AF_JOB_SCRATCH_ROOT": str(self.scratch_root),
            "AF_READINESS_ATTEMPTS": "3",
            "TEST_ROOT": str(self.root),
            "TEST_SCRATCH_ROOT": str(self.scratch_root),
            "TEST_BASE_DOMAIN": "photos.example.test",
            "TEST_VIPS_VERSION": "8.16.1-1",
            "TEST_GPU_GROUPS": "render,video",
        }
        self.env_file = self.root / "etc/photoprism/photoprism.env"
        self.unit_file = self.root / "etc/systemd/system/af-photoprism.service"
        self.app_dir = self.root / "opt/photoprism"
        self.data_dir = self.root / "var/lib/photoprism"
        self.db_file = self.data_dir / "storage/index.db"
        self.lock_file = self.root / "install/.photoprism.lock"

    def build_release_tarball(
        self,
        version: str,
        arch: str = "amd64",
        escaping_symlink: bool = False,
        elf_header: bool = False,
        restrictive_modes: bool = False,
    ) -> Path:
        """Build a tarball matching upstream PhotoPrism's ./-prefixed layout and chained SONAME symlinks."""
        tar_path = self.root / f"photoprism-{version}-{arch}.tar.gz"
        dir_mode = 0o2700 if restrictive_modes else 0o755
        exec_mode = 0o4700 if restrictive_modes else 0o755
        file_mode = 0o600 if restrictive_modes else 0o644
        if elf_header:
            fake_bin = b"\x7fELF" + b"\x00" * 60
        else:
            fake_bin = (
                FAKE_PHOTOPRISM_BIN
                .replace("__TEST_ROOT__", str(self.root))
                .replace("__VERSION_TAG__", version)
                .encode("utf-8")
            )
        with tarfile.open(tar_path, "w:gz") as tf:
            for d in (".", "./bin", "./lib", "./assets", "./assets/static"):
                di = tarfile.TarInfo(d)
                di.type = tarfile.DIRTYPE
                di.mode = dir_mode
                tf.addfile(di)

            bi = tarfile.TarInfo("./bin/photoprism")
            bi.size = len(fake_bin)
            bi.mode = exec_mode
            tf.addfile(bi, io.BytesIO(fake_bin))

            tf_so = b"fake-tensorflow-2.18.0\n"
            tfi = tarfile.TarInfo("./lib/libtensorflow.so.2.18.0")
            tfi.size = len(tf_so)
            tfi.mode = exec_mode
            tf.addfile(tfi, io.BytesIO(tf_so))

            # Chained intra-archive SONAME symlinks (matching official PhotoPrism Linux tarballs)
            s1 = tarfile.TarInfo("./lib/libtensorflow.so.2")
            s1.type = tarfile.SYMTYPE
            s1.linkname = "libtensorflow.so.2.18.0"
            tf.addfile(s1)

            s2 = tarfile.TarInfo("./lib/libtensorflow.so")
            s2.type = tarfile.SYMTYPE
            s2.linkname = "libtensorflow.so.2"
            tf.addfile(s2)

            onnx_so = b"fake-onnxruntime-1.20.0\n"
            oi = tarfile.TarInfo("./lib/libonnxruntime.so.1.20.0")
            oi.size = len(onnx_so)
            oi.mode = exec_mode
            tf.addfile(oi, io.BytesIO(onnx_so))

            os1 = tarfile.TarInfo("./lib/libonnxruntime.so")
            os1.type = tarfile.SYMTYPE
            os1.linkname = "libonnxruntime.so.1.20.0"
            tf.addfile(os1)

            asset_payload = f"photoprism-ui-{version}\n".encode("utf-8")
            ai = tarfile.TarInfo("./assets/static/index.html")
            ai.size = len(asset_payload)
            ai.mode = file_mode
            tf.addfile(ai, io.BytesIO(asset_payload))

            if escaping_symlink:
                bad = tarfile.TarInfo("./assets/escape")
                bad.type = tarfile.SYMTYPE
                bad.linkname = "../../../etc/passwd"
                tf.addfile(bad)

        return tar_path

    def run_script(self, action: str = "install", **extra_env) -> subprocess.CompletedProcess:
        src_path = ROOT / f"packages/package/{action}/{action}package-photoprism"
        rebased = rewrite_paths(self.root, src_path.read_text())
        script = self.root / f"{action}-photoprism.sh"
        script.write_text(rebased)
        script.chmod(0o755)
        run_env = {**self.base_env, **extra_env}
        for key in [k for k, v in run_env.items() if v is None]:
            del run_env[key]
        (self.root / ".af-test-env.json").write_text(
            json.dumps({k: v for k, v in run_env.items() if k.startswith("TEST_")})
        )
        return subprocess.run(["bash", str(script)], env=run_env, capture_output=True, text=True, timeout=180)

    def parse_env_file(self) -> dict[str, str]:
        result = {}
        for line in self.env_file.read_text().splitlines():
            s = line.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            k, v = s.split("=", 1)
            result[k.strip()] = v.strip()
        return result

    def read_db_version(self, db_path: Path) -> str:
        with tempfile.TemporaryDirectory(prefix="af-pp-read-") as tmp_dir:
            dst = Path(tmp_dir) / db_path.name
            shutil.copyfile(db_path, dst)
            for suf in ("-wal", "-shm"):
                sidecar = Path(str(db_path) + suf)
                if sidecar.exists():
                    shutil.copyfile(sidecar, Path(str(dst) + suf))
            uri = "file:" + urllib.parse.quote(str(dst), safe="/") + "?mode=ro"
            conn = sqlite3.connect(uri, uri=True)
            try:
                row = conn.execute("SELECT version FROM af_schema_meta WHERE id = 1").fetchone()
                return row[0] if row else ""
            finally:
                conn.close()

    def test_fresh_install_config_unit_secrets_and_readiness(self):
        secret_pass = "UltraSecretAdminPass#2026"
        res = self.run_script(
            "install",
            AF_APP_PORT="8490",
            TEST_VERSION="261007-65faaae5d",
            MASTER_USER="PhotoOwner.1_2-3",
            AF_CONFIG_PASS=secret_pass,
            TEST_LARGE_RELEASE_JSON="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        self.assertIn("[PROGRESS:10]", res.stdout)
        self.assertIn("[PROGRESS:100]", res.stdout)

        # Config file is strictly 0600 root-only, no PHOTOPRISM_DISABLE_CHOWN, non-empty .af-defaults.yml
        self.assertEqual(self.env_file.stat().st_mode & 0o777, 0o600)
        cfg = self.parse_env_file()
        expected_defaults_yml = self.app_dir / ".af-defaults.yml"
        self.assertTrue(expected_defaults_yml.is_file())
        self.assertGreater(expected_defaults_yml.stat().st_size, 0)
        self.assertEqual(expected_defaults_yml.stat().st_mode & 0o777, 0o644)
        self.assertEqual(cfg["PHOTOPRISM_HTTP_HOST"], "127.0.0.1")
        self.assertEqual(cfg["PHOTOPRISM_HTTP_PORT"], "8490")
        self.assertEqual(cfg["PHOTOPRISM_DEFAULTS_YAML"], str(expected_defaults_yml))
        self.assertEqual(cfg["PHOTOPRISM_DATABASE_DRIVER"], "sqlite")
        self.assertEqual(cfg["PHOTOPRISM_STORAGE_PATH"], str(self.data_dir / "storage"))
        self.assertEqual(cfg["PHOTOPRISM_ORIGINALS_PATH"], str(self.data_dir / "originals"))
        self.assertEqual(cfg["PHOTOPRISM_IMPORT_PATH"], str(self.data_dir / "import"))
        self.assertEqual(cfg["PHOTOPRISM_ASSETS_PATH"], str(self.app_dir / "assets"))
        self.assertEqual(cfg["PHOTOPRISM_SITE_URL"], "https://photoprism.photos.example.test/")
        self.assertEqual(cfg["PHOTOPRISM_AUTH_MODE"], "password")
        self.assertEqual(cfg["PHOTOPRISM_PUBLIC"], "false")
        self.assertEqual(cfg["PHOTOPRISM_DISABLE_TLS"], "true")
        self.assertEqual(cfg["PHOTOPRISM_DISABLE_RESTART"], "true")
        self.assertNotIn("PHOTOPRISM_DISABLE_CHOWN", cfg)
        self.assertEqual(cfg["DO_NOT_TRACK"], "true")
        self.assertEqual(cfg["ORT_DISABLE_TELEMETRY"], "1")
        self.assertEqual(cfg["DISABLE_TELEMETRY"], "1")
        self.assertEqual(len(cfg["PHOTOPRISM_AUTH_SECRET"]), 64)
        self.assertNotIn("PHOTOPRISM_ADMIN_PASSWORD", cfg)
        self.assertNotIn("PHOTOPRISM_ADMIN_PASSWORD_FILE", cfg)

        # Upstream singular storage/backup and storage/users created; unused storage/backups NOT created
        self.assertTrue((self.data_dir / "storage/backup").is_dir())
        self.assertTrue((self.data_dir / "storage/users").is_dir())
        self.assertFalse((self.data_dir / "storage/backups").exists())

        # Secrets never leak in stdout, stderr, logfile, or command argv; tzdata installed; --max-time 1800 used
        logfile_text = (self.root / "var/log/aetherflow/install-photoprism.log").read_text()
        cmds_text = (self.root / "commands.jsonl").read_text()
        cmds = [json.loads(line) for line in cmds_text.splitlines()]
        self.assertIn("tzdata", cmds_text)
        download_cmds = [c for c in cmds if c[0] == "curl" and any("releases/download/" in a for a in c)]
        self.assertTrue(download_cmds, "expected tarball download curl call")
        self.assertIn("--max-time", download_cmds[0])
        self.assertEqual(download_cmds[0][download_cmds[0].index("--max-time") + 1], "1800")
        combined = res.stdout + res.stderr + logfile_text + cmds_text
        self.assertNotIn(secret_pass, combined)
        self.assertNotIn(cfg["PHOTOPRISM_AUTH_SECRET"], combined)

        # Migration received lowercased admin user, password via child env, cwd=data_dir, umask=077, no fd 9 leak
        migrations = [json.loads(line) for line in (self.root / "migrations.jsonl").read_text().splitlines()]
        self.assertEqual(len(migrations), 1)
        self.assertEqual(migrations[0]["admin_user"], "photoowner.1_2-3")
        self.assertTrue(migrations[0]["has_admin_password_env"])
        self.assertFalse(migrations[0]["has_admin_password_file_env"])
        self.assertEqual(migrations[0]["defaults_yaml"], str(expected_defaults_yml))
        self.assertEqual(migrations[0]["defaults_yaml_loaded"], str(expected_defaults_yml))
        self.assertTrue(migrations[0]["seeded_pw"])
        self.assertEqual(
            migrations[0]["effective_pw_sha256"],
            hashlib.sha256(secret_pass.encode("utf-8")).hexdigest(),
        )
        runuser_recs = [json.loads(line) for line in (self.root / "runuser-inspect.jsonl").read_text().splitlines()]
        self.assertEqual(len(runuser_recs), 1)
        self.assertEqual(Path(runuser_recs[0]["cwd"]).resolve(), self.data_dir.resolve())
        self.assertEqual(runuser_recs[0]["umask"], 0o077)
        self.assertEqual(list(self.scratch_root.iterdir()), [])

        # Chained ML symlinks extracted properly; /usr/local/bin/photoprism symlink intentionally NOT created
        self.assertTrue((self.app_dir / "lib/libtensorflow.so.2").is_symlink())
        self.assertTrue((self.app_dir / "lib/libtensorflow.so").is_symlink())
        self.assertTrue((self.app_dir / "lib/libonnxruntime.so").is_symlink())
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261007-65faaae5d")
        self.assertFalse((self.root / "usr/local/bin/photoprism").exists())
        self.assertFalse((self.root / "usr/local/bin/photoprism").is_symlink())

        # Systemd unit hardening: SupplementaryGroups for existing GPU groups, no broken DeviceAllow
        unit_text = self.unit_file.read_text()
        self.assertIn("User=photoprism", unit_text)
        self.assertIn("SupplementaryGroups=render video", unit_text)
        self.assertIn("UMask=0077", unit_text)
        self.assertIn("NoNewPrivileges=yes", unit_text)
        self.assertIn("ProtectSystem=strict", unit_text)
        self.assertIn("ProtectHome=true", unit_text)
        self.assertIn("PrivateTmp=yes", unit_text)
        self.assertIn("PrivateDevices=no", unit_text)
        self.assertNotIn("DeviceAllow=", unit_text)
        self.assertNotIn("DevicePolicy=", unit_text)
        self.assertIn(f"ReadWritePaths={self.data_dir}", unit_text)
        self.assertIn(
            f"ExecStart={self.app_dir / 'bin/photoprism'} --http-host=127.0.0.1 --http-port=8490 --defaults-yaml={self.app_dir / '.af-defaults.yml'} start",
            unit_text,
        )

        readiness_urls = (self.root / "readiness-urls.log").read_text().splitlines()
        self.assertIn("http://127.0.0.1:8490/api/v1/status", readiness_urls)
        self.assertTrue(self.lock_file.exists())

    def test_defaults_yml_neutralized_and_silent_seed_failure_rolls_back(self):
        # Plant a leftover upstream .deb defaults.yml with AdminPassword: "insecure"
        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)
        (etc_dir / "defaults.yml").write_text('AdminPassword: "insecure"\nPublic: true\n')

        real_pass = "RealStrongAdminPass2026!"
        res = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            AF_CONFIG_PASS=real_pass,
            TEST_GPU_GROUPS="",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        migrations = [json.loads(line) for line in (self.root / "migrations.jsonl").read_text().splitlines()]
        self.assertEqual(
            migrations[0]["effective_pw_sha256"],
            hashlib.sha256(real_pass.encode("utf-8")).hexdigest(),
        )
        # No GPU groups present -> SupplementaryGroups directive omitted
        self.assertNotIn("SupplementaryGroups=", self.unit_file.read_text())

        # Now test fresh install where migrate silently exits 0 without seeding a password hash
        shutil.rmtree(self.app_dir)
        shutil.rmtree(self.data_dir)
        self.env_file.unlink()
        self.unit_file.unlink()
        self.lock_file.unlink()
        (self.root / "migrations.jsonl").unlink(missing_ok=True)

        res_silent = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            MASTER_USER="photoowner",
            AF_CONFIG_PASS=real_pass,
            TEST_FAILURE="silent-no-password",
        )
        self.assertNotEqual(res_silent.returncode, 0)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.env_file.exists())
        # Rollback must remove index.db and -wal/-shm so a subsequent retry re-seeds the admin
        self.assertFalse(self.db_file.exists())
        self.assertFalse(Path(str(self.db_file) + "-wal").exists())
        self.assertFalse(Path(str(self.db_file) + "-shm").exists())

        # Wrong superadmin username in SQLite (different from configured MASTER_USER) must also fail & roll back
        res_wrong_user = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            MASTER_USER="photoowner",
            AF_CONFIG_PASS=real_pass,
            TEST_FAILURE="wrong-admin-user",
        )
        self.assertNotEqual(res_wrong_user.returncode, 0)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.db_file.exists())
        self.assertFalse(Path(str(self.db_file) + "-wal").exists())
        self.assertFalse(Path(str(self.db_file) + "-shm").exists())

        # Retry without failure re-seeds the configured admin cleanly
        res_retry = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            MASTER_USER="photoowner",
            AF_CONFIG_PASS=real_pass,
        )
        self.assertEqual(res_retry.returncode, 0, res_retry.stdout + res_retry.stderr)
        self.assertTrue(self.lock_file.exists())
        self.assertTrue(self.db_file.exists())
        retry_migs = [json.loads(line) for line in (self.root / "migrations.jsonl").read_text().splitlines()]
        self.assertTrue(retry_migs[-1]["has_admin_password_env"])
        self.assertTrue(retry_migs[-1]["seeded_pw"])
        self.assertEqual(retry_migs[-1]["admin_user"], "photoowner")

    def test_real_wal_mode_db_post_migrate_check_creates_no_sidecars_in_live_dir(self):
        # Real SQLite WAL-mode DB: post-migrate verification queries a private 0700 copy so root
        # never opens the live DB directly (preventing root:root 0600 index.db-shm/-wal creation).
        res = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            MASTER_USER="WalAdmin",
            TEST_REAL_WAL="1",
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue(self.db_file.exists())
        # Confirm SQLite header bytes 18-19 are WAL mode (2, 2)
        header = self.db_file.read_bytes()[:20]
        self.assertEqual(header[18:20], b"\x02\x02")
        # Live storage dir must contain NO -shm or -wal created by root verification
        self.assertFalse(Path(str(self.db_file) + "-shm").exists())
        self.assertFalse(Path(str(self.db_file) + "-wal").exists())
        # Private verification temp dir under scratch_root must be cleaned up
        self.assertEqual(list(self.scratch_root.iterdir()), [])

    def test_disk_space_check_and_download_timeout_override(self):
        res_low = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            TEST_LOW_DISK="1",
        )
        self.assertNotEqual(res_low.returncode, 0)
        cmds_low = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
        self.assertNotIn('"apt-get"', cmds_low)
        self.assertNotIn('"curl"', cmds_low)
        self.assertFalse(self.app_dir.exists())

        res_ok = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            AF_DOWNLOAD_MAX_TIME="3600",
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
        dl = [c for c in cmds if c[0] == "curl" and any("releases/download/" in a for a in c)]
        self.assertTrue(dl)
        self.assertEqual(dl[-1][dl[-1].index("--max-time") + 1], "3600")

    def test_preflight_failures_and_bad_passwords_leave_no_etc_photoprism(self):
        # Blank password, >72-byte bcrypt password, invalid admin usernames, invalid ports/bind/target version
        cases = [
            {"AF_CONFIG_PASS": "     ", "MASTER_PASS": "     "},
            {"AF_CONFIG_PASS": "x" * 73, "MASTER_PASS": "x" * 73},
            {"MASTER_USER": "bad..user"},
            {"MASTER_USER": "bad%user"},
            {"MASTER_USER": "bad user"},
            {"MASTER_USER": "bad/user"},
            {"MASTER_USER": "a" * 65},
            {"MASTER_USER": ".admin"},
            {"MASTER_USER": "__admin"},
            {"MASTER_USER": "_.admin"},
            {"AF_APP_PORT": "80"},
            {"AF_APP_PORT": "70000"},
            {"AF_APP_PORT": "abc"},
            {"AF_BIND_ADDRESS": "127.0.0.1;rm -rf /"},
            {"AF_TARGET_VERSION": "../261007-65faaae5d"},
            {"AF_TARGET_VERSION": ".261007-65faaae5d"},
            {"AF_TARGET_VERSION": "261007..65faaae5d"},
        ]
        for extra in cases:
            with self.subTest(extra=extra):
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d", **extra)
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse((self.root / "etc/photoprism").exists(), "preflight must not create /etc/photoprism")
                self.assertFalse(self.app_dir.exists())
                self.assertFalse(self.lock_file.exists())

    def test_path_validation_rejects_relative_dsn_managed_trees_and_unit_metachars(self):
        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)
        bad_env_contents = [
            ("relative-dsn-bare", "PHOTOPRISM_DATABASE_DSN=index.db\n"),
            ("relative-dsn-dot", "PHOTOPRISM_DATABASE_DSN=./custom.sqlite3\n"),
            ("relative-dsn-file", "PHOTOPRISM_DATABASE_DSN=file:rel.db?_busy_timeout=5000\n"),
            ("storage-under-opt", f"PHOTOPRISM_STORAGE_PATH={self.app_dir / 'storage'}\n"),
            ("originals-under-etc", f"PHOTOPRISM_ORIGINALS_PATH={etc_dir / 'originals'}\n"),
            ("import-under-opt", f"PHOTOPRISM_IMPORT_PATH={self.app_dir / 'import'}\n"),
            ("dsn-under-etc", f"PHOTOPRISM_DATABASE_DSN={etc_dir / 'index.db'}\n"),
            ("dsn-under-opt", f"PHOTOPRISM_DATABASE_DSN={self.app_dir / 'index.db'}\n"),
            ("percent-specifier", f"PHOTOPRISM_ORIGINALS_PATH={self.root / 'srv/photos%u'}\n"),
            ("single-quote", "PHOTOPRISM_ORIGINALS_PATH=" + str(self.root / "srv/bob's-photos") + "\n"),
            ("control-char", f"PHOTOPRISM_IMPORT_PATH={self.root / 'srv/photos\x1bdir'}\n"),
            ("percent-in-dsn", f"PHOTOPRISM_DATABASE_DSN={self.root / 'srv/pp%db/index.db'}\n"),
        ]
        for label, content in bad_env_contents:
            with self.subTest(case=label):
                self.env_file.write_text(content)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res.returncode, 0, f"expected rejection for {label}")
                cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                self.assertNotIn('"apt-get"', cmds)
                self.assertFalse(self.app_dir.exists())
                self.assertFalse(self.lock_file.exists())

    def test_migrate_launcher_env_allowlist_and_etc_dir_permissions(self):
        # 1. Disallowed keys (LD_PRELOAD, LD_LIBRARY_PATH, PATH, BASH_ENV) in photoprism.env are dropped
        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)
        self.env_file.write_text(
            "LD_PRELOAD=/tmp/evil.so\n"
            "LD_LIBRARY_PATH=/tmp/evil\n"
            "PATH=/tmp/evil\n"
            "BASH_ENV=/tmp/evil.sh\n"
            "PHOTOPRISM_WORKERS=2\n"
            "TF_CPP_MIN_LOG_LEVEL=3\n"
        )
        res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        recs = [json.loads(line) for line in (self.root / "runuser-inspect.jsonl").read_text().splitlines()]
        self.assertEqual(len(recs), 1)
        self.assertNotIn("LD_PRELOAD", recs[0]["env_keys"])
        self.assertNotIn("LD_LIBRARY_PATH", recs[0]["env_keys"])
        self.assertNotIn("BASH_ENV", recs[0]["env_keys"])
        self.assertNotEqual(recs[0]["path"], "/tmp/evil")
        self.assertIn("PHOTOPRISM_WORKERS", recs[0]["env_keys"])
        self.assertIn("TF_CPP_MIN_LOG_LEVEL", recs[0]["env_keys"])

        # 2. Group-writable or world-writable /etc/photoprism fails closed in preflight BEFORE
        # parsing photoprism.env, apt-get, curl, or runuser.
        orig_env_content = self.env_file.read_text()
        for bad_mode in (0o775, 0o757):
            with self.subTest(mode=oct(bad_mode)):
                (self.root / "runuser-inspect.jsonl").unlink(missing_ok=True)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                self.env_file.write_text("export PHOTOPRISM_DATABASE_DRIVER=mysql\n")
                etc_dir.chmod(bad_mode)
                try:
                    res_bad = self.run_script(
                        "install",
                        AF_PACKAGE_ACTION="reinstall",
                        TEST_VERSION="261007-65faaae5d",
                    )
                    self.assertNotEqual(res_bad.returncode, 0)
                    self.assertFalse((self.root / "runuser-inspect.jsonl").exists())
                    cmds_bad = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                    self.assertNotIn('"apt-get"', cmds_bad)
                    self.assertNotIn('"curl"', cmds_bad)
                    self.assertIn("chmod 0750", res_bad.stderr)
                    self.assertNotIn("export", res_bad.stderr)
                    self.assertNotIn("mysql", res_bad.stderr)
                finally:
                    etc_dir.chmod(0o750)
                    self.env_file.write_text(orig_env_content)

    def test_symlinked_storage_cache_refused_and_target_untouched(self):
        victim = self.root / "var/lib/root-victim"
        victim.mkdir(parents=True, exist_ok=True)
        victim.chmod(0o700)
        (victim / "secret.txt").write_text("do-not-touch")

        storage_dir = self.data_dir / "storage"
        storage_dir.mkdir(parents=True, exist_ok=True)
        for sub in ("cache", "backup", "users", "settings"):
            with self.subTest(storage_sub=sub):
                link_path = storage_dir / sub
                link_path.unlink(missing_ok=True)
                link_path.symlink_to(victim)
                try:
                    res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                    self.assertNotEqual(res.returncode, 0, f"expected refusal for symlinked storage/{sub}")
                    self.assertEqual(victim.stat().st_mode & 0o777, 0o700)
                    self.assertEqual((victim / "secret.txt").read_text(), "do-not-touch")
                    self.assertFalse(self.app_dir.exists())
                    self.assertFalse(self.lock_file.exists())
                finally:
                    link_path.unlink(missing_ok=True)

    def test_external_db_fails_closed_and_custom_sqlite_dsn_rolls_back(self):
        # 1. External DB drivers fail closed before mutation
        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)
        for driver in ("mysql", "mariadb", "postgres"):
            with self.subTest(driver=driver):
                self.env_file.write_text(f"PHOTOPRISM_DATABASE_DRIVER={driver}\n")
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse(self.app_dir.exists())
                self.assertFalse(self.lock_file.exists())

        # 2. Custom non-.db SQLite DSN (custom.sqlite3) installs cleanly and rolls back db + -wal/-shm
        custom_db = self.root / "srv/pp-db/custom.sqlite3"
        self.env_file.write_text(
            f"PHOTOPRISM_DATABASE_DRIVER=sqlite\nPHOTOPRISM_DATABASE_DSN={custom_db}?_busy_timeout=5000\n"
        )
        res1 = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(custom_db.exists())
        self.assertEqual(self.read_db_version(custom_db), "261007-65faaae5d")
        self.assertIn(str(custom_db.parent), self.unit_file.read_text())

        pre_wal = Path(str(custom_db) + "-wal").read_bytes()
        pre_shm = Path(str(custom_db) + "-shm").read_bytes()

        for fail_mode in ("migration", "readiness"):
            with self.subTest(fail_mode=fail_mode):
                res_fail = self.run_script(
                    "install",
                    AF_PACKAGE_ACTION="update",
                    TEST_VERSION="261029-963b58c50",
                    TEST_FAILURE=fail_mode,
                )
                self.assertNotEqual(res_fail.returncode, 0)
                self.assertEqual(self.read_db_version(custom_db), "261007-65faaae5d")
                self.assertEqual(Path(str(custom_db) + "-wal").read_bytes(), pre_wal)
                self.assertEqual(Path(str(custom_db) + "-shm").read_bytes(), pre_shm)
                self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261007-65faaae5d")

    def test_ipv6_wildcard_binds_spaces_in_rw_paths_and_protect_home_rejection(self):
        # 1. IPv6 ::1 bind brackets SITE_URL and readiness probe URL
        res_v6 = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            TEST_BASE_DOMAIN="",
            AF_BIND_ADDRESS="::1",
            AF_APP_PORT="8492",
        )
        self.assertEqual(res_v6.returncode, 0, res_v6.stdout + res_v6.stderr)
        cfg = self.parse_env_file()
        self.assertEqual(cfg["PHOTOPRISM_HTTP_HOST"], "::1")
        self.assertEqual(cfg["PHOTOPRISM_SITE_URL"], "http://[::1]:8492/")
        readiness_urls = (self.root / "readiness-urls.log").read_text().splitlines()
        self.assertIn("http://[::1]:8492/api/v1/status", readiness_urls)

        # 2. Wildcard :: probes [::1], and spaces in PHOTOPRISM_ORIGINALS_PATH are quoted in ReadWritePaths
        spaced_dir = self.root / "srv/My Family Photos"
        spaced_dir.mkdir(parents=True, exist_ok=True)
        env_text = self.env_file.read_text().replace(
            f"PHOTOPRISM_ORIGINALS_PATH={self.data_dir / 'originals'}",
            f"PHOTOPRISM_ORIGINALS_PATH={spaced_dir}",
        )
        self.env_file.write_text(env_text)
        (self.root / "readiness-urls.log").unlink(missing_ok=True)

        res_wild_v6 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="reinstall",
            TEST_VERSION="261007-65faaae5d",
            TEST_BASE_DOMAIN="",
            AF_BIND_ADDRESS="::",
            AF_APP_PORT="8492",
        )
        self.assertEqual(res_wild_v6.returncode, 0, res_wild_v6.stdout + res_wild_v6.stderr)
        self.assertEqual(self.parse_env_file()["PHOTOPRISM_HTTP_HOST"], "::")
        self.assertEqual(self.parse_env_file()["PHOTOPRISM_SITE_URL"], "http://[::1]:8492/")
        self.assertIn("http://[::1]:8492/api/v1/status", (self.root / "readiness-urls.log").read_text().splitlines())
        self.assertIn(f'"{spaced_dir}"', self.unit_file.read_text())

        # 3. Wildcard 0.0.0.0 probes 127.0.0.1
        (self.root / "readiness-urls.log").unlink(missing_ok=True)
        res_wild_v4 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="reinstall",
            TEST_VERSION="261007-65faaae5d",
            TEST_BASE_DOMAIN="",
            AF_BIND_ADDRESS="0.0.0.0",
            AF_APP_PORT="8492",
        )
        self.assertEqual(res_wild_v4.returncode, 0, res_wild_v4.stdout + res_wild_v4.stderr)
        self.assertIn("http://127.0.0.1:8492/api/v1/status", (self.root / "readiness-urls.log").read_text().splitlines())

        # 4. /home paths rejected under ProtectHome=true
        home_photos = self.root / "home/alice/photos"
        self.env_file.write_text(
            self.env_file.read_text().replace(str(spaced_dir), str(home_photos))
        )
        res_home = self.run_script("install", TEST_VERSION="261029-963b58c50")
        self.assertNotEqual(res_home.returncode, 0)
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261007-65faaae5d")

    def test_libvips_version_check_fallback_and_ldd_undefined_symbol_rejection(self):
        # 1. Too-old libvips (Ubuntu 22.04 ships 8.12) fails cleanly BEFORE ANY apt-get install or download
        res_old = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            TEST_NO_VIPS_T64="1",
            TEST_VIPS_VERSION="8.12.1-1build1",
        )
        self.assertNotEqual(res_old.returncode, 0)
        cmds_old = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
        self.assertFalse(any(c[0] == "apt-get" and "install" in c for c in cmds_old), "must refuse old libvips before apt-get install")
        self.assertFalse(any("releases/download/" in " ".join(c) for c in cmds_old))
        self.assertFalse(self.app_dir.exists())

        # 2. Debian 12 libvips42 8.14.1 succeeds with multiarch dpkg-query (${pkg}:${ARCH}) and deterministic multiline parsing
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_ok = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            TEST_BASE_DOMAIN="",
            TEST_NO_VIPS_T64="1",
            TEST_VIPS_VERSION="8.14.1-3+deb12u1",
            TEST_VIPS_MULTIARCH="1",
            TEST_VIPS_MULTILINE_FORCE="1",
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        cmds_ok = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
        dpkg_q = [c for c in cmds_ok if c[0] == "dpkg-query"]
        self.assertTrue(any(c[-1] == "libvips42:amd64" for c in dpkg_q), f"expected arch-qualified dpkg-query, got {dpkg_q}")
        apt_installs = [c for c in cmds_ok if c[0] == "apt-get" and "install" in c]
        self.assertTrue(any("libvips42:amd64" in c for c in apt_installs))
        self.assertFalse(any("libvips42t64:amd64" in c for c in apt_installs))
        self.assertEqual(self.parse_env_file()["PHOTOPRISM_SITE_URL"], "http://127.0.0.1:8406/")

        # 3. ELF binary with ldd -r undefined symbol rejected before mutating running install
        self.build_release_tarball("261029-963b58c50", "amd64", elf_header=True)
        res_ldd = self.run_script(
            "install",
            TEST_VERSION="261029-963b58c50",
            TEST_LDD_OUTPUT="undefined symbol: vips_image_new_from_buffer (./bin/photoprism)",
        )
        self.assertNotEqual(res_ldd.returncode, 0)
        self.assertIn(["ldd", "-r"], [[c[0], c[1]] for c in map(json.loads, (self.root / "commands.jsonl").read_text().splitlines()) if len(c) >= 2])
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261007-65faaae5d")

    def test_update_reinstall_and_af_target_version_pin(self):
        # Exact AF_TARGET_VERSION pin on fresh install
        res1 = self.run_script(
            "install",
            AF_TARGET_VERSION="261007-65faaae5d",
            TEST_VERSION="261007-65faaae5d",
            TEST_RAND_HEX_BYTE="ab",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertIn("releases/tags/261007-65faaae5d", (self.root / "commands.jsonl").read_text())
        original_secret = self.parse_env_file()["PHOTOPRISM_AUTH_SECRET"]

        custom_originals = self.root / "srv/family-photos"
        custom_import = self.root / "srv/photo-import"
        custom_originals.mkdir(parents=True, exist_ok=True)
        custom_import.mkdir(parents=True, exist_ok=True)
        (custom_originals / "vacation.jpg").write_text("jpeg-bytes")

        env_text = self.env_file.read_text()
        env_text = env_text.replace(
            f"PHOTOPRISM_ORIGINALS_PATH={self.data_dir / 'originals'}",
            f"PHOTOPRISM_ORIGINALS_PATH={custom_originals}",
        ).replace(
            f"PHOTOPRISM_IMPORT_PATH={self.data_dir / 'import'}",
            f"PHOTOPRISM_IMPORT_PATH={custom_import}",
        ).replace(
            "PHOTOPRISM_SITE_URL=https://photoprism.photos.example.test/",
            "PHOTOPRISM_SITE_URL=https://gallery.custom.example/",
        ) + "PHOTOPRISM_WORKERS=3\nPHOTOPRISM_DISABLE_CHOWN=true\n"
        self.env_file.write_text(env_text)

        res2 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8491",
            TEST_VERSION="261029-963b58c50",
            TEST_RAND_HEX_BYTE="ef",
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)

        cfg = self.parse_env_file()
        self.assertEqual(cfg["PHOTOPRISM_AUTH_SECRET"], original_secret)
        self.assertEqual(cfg["PHOTOPRISM_HTTP_PORT"], "8491")
        self.assertEqual(cfg["PHOTOPRISM_ORIGINALS_PATH"], str(custom_originals))
        self.assertEqual(cfg["PHOTOPRISM_IMPORT_PATH"], str(custom_import))
        self.assertEqual(cfg["PHOTOPRISM_SITE_URL"], "https://gallery.custom.example/")
        self.assertEqual(cfg["PHOTOPRISM_WORKERS"], "3")
        self.assertNotIn("PHOTOPRISM_DISABLE_CHOWN", cfg)
        self.assertEqual(self.env_file.stat().st_mode & 0o777, 0o600)
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261029-963b58c50")
        self.assertEqual((custom_originals / "vacation.jpg").read_text(), "jpeg-bytes")

        unit_text = self.unit_file.read_text()
        self.assertIn(str(custom_originals), unit_text)
        self.assertIn(str(custom_import), unit_text)

        # Retained DB did not re-pass admin password on update
        migrations = [json.loads(line) for line in (self.root / "migrations.jsonl").read_text().splitlines()]
        self.assertEqual(len(migrations), 2)
        self.assertFalse(migrations[1]["has_admin_password_env"])

        # Downgrade refused before mutation
        res_down = self.run_script("install", TEST_VERSION="261007-65faaae5d", AF_TARGET_VERSION="261007-65faaae5d")
        self.assertNotEqual(res_down.returncode, 0)
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261029-963b58c50")

        # Same-version reinstall preserves secrets and data
        res_re = self.run_script(
            "install",
            AF_PACKAGE_ACTION="reinstall",
            AF_APP_PORT="8491",
            TEST_VERSION="261029-963b58c50",
            TEST_RAND_HEX_BYTE="99",
        )
        self.assertEqual(res_re.returncode, 0, res_re.stdout + res_re.stderr)
        self.assertEqual(self.parse_env_file()["PHOTOPRISM_AUTH_SECRET"], original_secret)
        self.assertEqual((custom_originals / "vacation.jpg").read_text(), "jpeg-bytes")

    def test_checksum_mismatch_missing_digest_and_escaping_tar_fail_before_mutation(self):
        res1 = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        before_version = (self.app_dir / ".af-version").read_text()
        before_env = self.env_file.read_text()
        before_db_ver = self.read_db_version(self.db_file)

        # Missing digest must fail BEFORE downloading the ~400 MB tarball
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_missing = self.run_script("install", TEST_VERSION="261029-963b58c50", TEST_FAILURE="missing-digest")
        self.assertNotEqual(res_missing.returncode, 0)
        self.assertNotIn("releases/download/", (self.root / "commands.jsonl").read_text())
        self.assertEqual((self.app_dir / ".af-version").read_text(), before_version)
        self.assertEqual(self.env_file.read_text(), before_env)
        self.assertEqual(self.read_db_version(self.db_file), before_db_ver)

        res_mismatch = self.run_script("install", TEST_VERSION="261029-963b58c50", TEST_FAILURE="checksum-mismatch")
        self.assertNotEqual(res_mismatch.returncode, 0)
        self.assertEqual((self.app_dir / ".af-version").read_text(), before_version)
        self.assertEqual(self.env_file.read_text(), before_env)
        self.assertTrue((self.root / "active-af-photoprism.service").exists())

        self.build_release_tarball("261029-963b58c50", "amd64", escaping_symlink=True)
        res_bad_tar = self.run_script("install", TEST_VERSION="261029-963b58c50")
        self.assertNotEqual(res_bad_tar.returncode, 0)
        self.assertEqual((self.app_dir / ".af-version").read_text(), before_version)
        self.assertTrue((self.root / "active-af-photoprism.service").exists())

    def test_failed_migration_and_failed_readiness_roll_back_sqlite_wal_shm_and_app(self):
        # Fresh install failing readiness after migrate wrote upstream init files (storage/serial,
        # storage/cache/.ppignore) must NOT write lock or CLI symlink, removes app/unit/env/DB and
        # empty dirs, and keeps the photoprism user + remaining non-empty data dirs safely.
        res_fresh_fail = self.run_script("install", TEST_VERSION="261007-65faaae5d", TEST_FAILURE="readiness")
        self.assertNotEqual(res_fresh_fail.returncode, 0)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse((self.root / "usr/local/bin/photoprism").exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.env_file.exists())
        self.assertFalse((self.root / "etc/photoprism").exists())
        self.assertFalse(self.db_file.exists())
        self.assertFalse(Path(str(self.db_file) + "-wal").exists())
        self.assertFalse(Path(str(self.db_file) + "-shm").exists())
        self.assertTrue((self.data_dir / "storage/serial").is_file())
        self.assertTrue((self.data_dir / "storage/cache/.ppignore").is_file())
        self.assertTrue(self.data_dir.exists())
        self.assertTrue((self.root / "users/photoprism").exists())
        self.assertIn("Keeping the 'photoprism' system user", res_fresh_fail.stderr)

        res1 = self.run_script("install", TEST_VERSION="261007-65faaae5d", AF_APP_PORT="8406")
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        pre_wal = (self.data_dir / "storage/index.db-wal").read_bytes()
        pre_shm = (self.data_dir / "storage/index.db-shm").read_bytes()
        pre_env = self.env_file.read_text()
        pre_unit = self.unit_file.read_text()

        for fail_mode in ("migration", "restart", "readiness"):
            with self.subTest(fail_mode=fail_mode):
                (self.root / "restart-failed-once").unlink(missing_ok=True)
                res_fail = self.run_script(
                    "install",
                    AF_PACKAGE_ACTION="update",
                    AF_APP_PORT="8495",
                    TEST_VERSION="261029-963b58c50",
                    TEST_FAILURE=fail_mode,
                )
                self.assertNotEqual(res_fail.returncode, 0)
                self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261007-65faaae5d")
                self.assertTrue((self.app_dir / ".af-defaults.yml").is_file())
                self.assertEqual(self.read_db_version(self.db_file), "261007-65faaae5d")
                self.assertEqual((self.data_dir / "storage/index.db-wal").read_bytes(), pre_wal)
                self.assertEqual((self.data_dir / "storage/index.db-shm").read_bytes(), pre_shm)
                self.assertEqual(self.env_file.read_text(), pre_env)
                self.assertEqual(self.unit_file.read_text(), pre_unit)
                self.assertTrue((self.root / "active-af-photoprism.service").exists())

        # backup_configured_database failure before migrate must abort cleanly with rollback (no migrate called)
        migs_before = len((self.root / "migrations.jsonl").read_text().splitlines())
        res_db_bak = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            AF_APP_PORT="8495",
            TEST_VERSION="261029-963b58c50",
            TEST_FAILURE="db-backup",
        )
        self.assertNotEqual(res_db_bak.returncode, 0)
        self.assertEqual(len((self.root / "migrations.jsonl").read_text().splitlines()), migs_before)
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261007-65faaae5d")
        self.assertEqual(self.read_db_version(self.db_file), "261007-65faaae5d")
        self.assertEqual((self.data_dir / "storage/index.db-wal").read_bytes(), pre_wal)
        self.assertEqual((self.data_dir / "storage/index.db-shm").read_bytes(), pre_shm)
        self.assertEqual(self.env_file.read_text(), pre_env)
        self.assertEqual(self.unit_file.read_text(), pre_unit)
        self.assertTrue((self.root / "active-af-photoprism.service").exists())
        self.assertFalse(list((self.root / "opt").glob("photoprism.af-backup.*/.af-archive-pending")))

    def test_fake_binary_rejects_misplaced_defaults_yaml_flag(self):
        res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        bin_path = self.app_dir / "bin/photoprism"
        bad = subprocess.run(
            [str(bin_path), "migrate", "--defaults-yaml", "/dev/null"],
            env={**self.base_env, "PHOTOPRISM_STORAGE_PATH": str(self.data_dir / "storage")},
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn("misplaced", bad.stderr)

    def test_retained_uninstall_and_delete_data_purge(self):
        res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        (self.data_dir / "originals/family.jpg").write_text("precious-photo")

        # Simulate a legacy /usr/local/bin/photoprism symlink pointing into /opt/photoprism/; upgrade removes it
        legacy_cli = self.root / "usr/local/bin/photoprism"
        legacy_cli.symlink_to(self.app_dir / "bin/photoprism")
        res_up = self.run_script("install", TEST_VERSION="261029-963b58c50")
        self.assertEqual(res_up.returncode, 0, res_up.stdout + res_up.stderr)
        self.assertFalse(legacy_cli.exists())
        self.assertFalse(legacy_cli.is_symlink())
        self.assertTrue(list((self.root / "opt").glob("photoprism.af-backup.*")))

        # Record an operator-relocated external storage path in photoprism.env; DELETE_DATA=true must leave it untouched and notify
        ext_storage = self.root / "srv/operator-storage"
        ext_storage.mkdir(parents=True, exist_ok=True)
        (ext_storage / "keep-me.txt").write_text("operator-owned")
        self.env_file.write_text(
            self.env_file.read_text().replace(
                f"PHOTOPRISM_STORAGE_PATH={self.data_dir / 'storage'}",
                f"PHOTOPRISM_STORAGE_PATH={ext_storage}",
            )
        )

        rem_retain = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(rem_retain.returncode, 0, rem_retain.stdout + rem_retain.stderr)
        self.assertFalse(self.app_dir.exists())
        self.assertFalse((self.app_dir / ".af-defaults.yml").exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(legacy_cli.exists())
        self.assertTrue(self.data_dir.exists())
        self.assertEqual((self.data_dir / "originals/family.jpg").read_text(), "precious-photo")
        self.assertTrue(self.env_file.exists())
        self.assertTrue((self.root / "users/photoprism").exists())

        rem_purge = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(rem_purge.returncode, 0, rem_purge.stdout + rem_purge.stderr)
        self.assertFalse(self.data_dir.exists())
        self.assertFalse((self.root / "etc/photoprism").exists())
        self.assertFalse(list((self.root / "opt").glob("photoprism.af-backup.*")))
        self.assertFalse((self.root / "users/photoprism").exists())
        self.assertFalse(self.lock_file.exists())
        self.assertEqual((ext_storage / "keep-me.txt").read_text(), "operator-owned")
        self.assertIn(str(ext_storage), rem_purge.stdout)

        # Remover must unlink the symlink itself without following it to delete target/.af-version
        victim_dir = self.root / "opt/victim-dir"
        victim_dir.mkdir(parents=True, exist_ok=True)
        (victim_dir / ".af-version").write_text("keep-me\n")
        self.app_dir.symlink_to(victim_dir)
        rem_sym = self.run_script("remove", DELETE_DATA="false")
        self.assertEqual(rem_sym.returncode, 0, rem_sym.stdout + rem_sym.stderr)
        self.assertFalse(self.app_dir.is_symlink())
        self.assertEqual((victim_dir / ".af-version").read_text(), "keep-me\n")

    def test_installer_fixture_matrix_compatibility(self):
        """Verify install/remove scripts run cleanly inside catalog matrix InstallerFixture (with round-3 hooks)."""
        with InstallerFixture("photoprism") as fixture:
            stub_bytes = (fixture.root / "host-command").read_bytes()
            tar_path = fixture.root / "release.tar.gz"
            with tarfile.open(tar_path, "w:gz") as tf:
                info = tarfile.TarInfo("./bin/photoprism")
                info.size = len(stub_bytes)
                info.mode = 0o755
                tf.addfile(info, io.BytesIO(stub_bytes))
                ai = tarfile.TarInfo("./assets/static/index.html")
                ai.size = 12
                ai.mode = 0o644
                tf.addfile(ai, io.BytesIO(b"photoprism\n\n"))

            digest = hashlib.sha256(tar_path.read_bytes()).hexdigest()
            orig_curl = fixture.root / "orig-bin/curl"
            orig_curl.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(fixture.root / "host-command", orig_curl)
            orig_curl.chmod(0o755)
            curl_code = (
                f"#!/usr/bin/python3\n"
                f"import json, os, sys\n"
                f"args = sys.argv[1:]\n"
                f"url = next((a for a in args if a.startswith('http')), '')\n"
                f"if '/repos/photoprism/photoprism/releases/' in url:\n"
                f"    ver = os.environ.get('AF_FIXTURE_VERSION', '2.1.0')\n"
                f"    name = f'photoprism_{{ver}}-linux-amd64.tar.gz'\n"
                f"    print(json.dumps({{'tag_name': ver, 'assets': [{{'name': name, 'digest': 'sha256:{digest}', 'browser_download_url': f'https://github.com/photoprism/photoprism/releases/download/{{ver}}/{{name}}'}}]}}))\n"
                f"    sys.exit(0)\n"
                f"os.execv('{orig_curl}', ['{orig_curl}', *args])\n"
            )
            for curl_path in (fixture.commands / "curl", fixture.root / "usr/bin/curl", fixture.root / "usr/sbin/curl"):
                curl_path.write_text(curl_code)
                curl_path.chmod(0o755)

            # Simulate the round-3 HOST_COMMAND hooks: apt-cache policy + multiarch dpkg-query
            apt_cache_code = (
                "#!/usr/bin/python3\n"
                "import sys\n"
                "args = sys.argv[1:]\n"
                "if args and args[0] == 'policy' and len(args) >= 2:\n"
                "    pkg = args[1].split(':', 1)[0]\n"
                "    if pkg in ('libvips42t64', 'libvips42'):\n"
                "        print(f'{pkg}:\\n  Installed: (none)\\n  Candidate: 8.16.1-1')\n"
            )
            for ac_path in (fixture.commands / "apt-cache", fixture.root / "usr/bin/apt-cache", fixture.root / "usr/sbin/apt-cache"):
                ac_path.write_text(apt_cache_code)
                ac_path.chmod(0o755)

            orig_dq = fixture.root / "orig-bin/dpkg-query"
            shutil.copyfile(fixture.root / "host-command", orig_dq)
            orig_dq.chmod(0o755)
            dq_code = (
                "#!/usr/bin/python3\n"
                "import os, sys\n"
                "args = sys.argv[1:]\n"
                "if args and args[-1].split(':', 1)[0] in ('libvips42t64', 'libvips42'):\n"
                "    print(('installed ' if any('db:Status-Status' in a for a in args) else '') + '8.16.1-1')\n"
                "    sys.exit(0)\n"
                f"os.execv('{orig_dq}', ['{orig_dq}', *args])\n"
            )
            for dq_path in (fixture.commands / "dpkg-query", fixture.root / "usr/bin/dpkg-query", fixture.root / "usr/sbin/dpkg-query"):
                dq_path.write_text(dq_code)
                dq_path.chmod(0o755)

            # Simulate the round-2 HOST_COMMAND photoprism migrate SQLite hook (lowercased admin user)
            orig_runuser = fixture.root / "orig-bin/runuser"
            shutil.copyfile(fixture.root / "host-command", orig_runuser)
            orig_runuser.chmod(0o755)
            runuser_code = (
                "#!/usr/bin/python3\n"
                "import contextlib, os, pathlib, sqlite3, sys\n"
                "args = sys.argv[1:]\n"
                "if 'migrate' in args and os.environ.get('PHOTOPRISM_STORAGE_PATH'):\n"
                "    db_path = pathlib.Path(os.environ['PHOTOPRISM_STORAGE_PATH']) / 'index.db'\n"
                "    db_path.parent.mkdir(parents=True, exist_ok=True)\n"
                "    with contextlib.closing(sqlite3.connect(db_path)) as db, db:\n"
                "        db.execute('CREATE TABLE IF NOT EXISTS auth_users (id INTEGER PRIMARY KEY, user_uid TEXT, user_name TEXT, super_admin INTEGER, can_login INTEGER, deleted_at TEXT)')\n"
                "        db.execute('CREATE TABLE IF NOT EXISTS passwords (uid TEXT PRIMARY KEY, hash TEXT)')\n"
                "        db.execute(\"INSERT OR IGNORE INTO auth_users (id, user_uid, user_name, super_admin, can_login, deleted_at) VALUES (1, 'u0000000000admin', ?, 1, 1, NULL)\", (os.environ.get('PHOTOPRISM_ADMIN_USER', 'admin').strip().lower(),))\n"
                "        if os.environ.get('PHOTOPRISM_ADMIN_PASSWORD'):\n"
                "            db.execute(\"INSERT OR IGNORE INTO passwords (uid, hash) VALUES ('u0000000000admin', ?)\", ('$2a$12$' + 'a' * 53,))\n"
                f"os.execv('{orig_runuser}', ['{orig_runuser}', *args])\n"
            )
            for ru_path in (fixture.commands / "runuser", fixture.root / "usr/bin/runuser", fixture.root / "usr/sbin/runuser"):
                ru_path.write_text(runuser_code)
                ru_path.chmod(0o755)

            for action in ("install", "remove"):
                src = ROOT / f"packages/package/{action}/{action}package-photoprism"
                script = fixture.file(f"packages/package/{action}/{action}package-photoprism", fixture.rewrite(src.read_text()))
                script.chmod(0o755)
                env = {
                    **os.environ,
                    "PATH": f"{fixture.commands}:{os.environ['PATH']}",
                    "AF_FIXTURE_ROOT": str(fixture.root),
                    "AF_FIXTURE_APP": "photoprism",
                    "AF_FIXTURE_VERSION": "2.1.0",
                    "AF_APP_PORT": "18406",
                    "AF_READINESS_ATTEMPTS": "3",
                    "AF_JOB_SCRATCH_ROOT": str(fixture.root / "tmp"),
                    "DELETE_DATA": "true" if action == "remove" else "false",
                }
                res = subprocess.run(["bash", str(script)], env=env, capture_output=True, text=True, timeout=180)
                log_file = fixture.root / f"var/log/aetherflow/{action}-photoprism.log"
                log_tail = log_file.read_text() if log_file.exists() else ""
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr + "\nLOG:\n" + log_tail)
                if action == "install":
                    self.assertIn("PHOTOPRISM_HTTP_PORT=18406", (fixture.root / "etc/photoprism/photoprism.env").read_text())
                    self.assertEqual((fixture.root / "opt/photoprism/.af-version").read_text().strip(), "2.1.0")
                    self.assertTrue((fixture.root / "install/.photoprism.lock").exists())
                else:
                    self.assertFalse((fixture.root / "var/lib/photoprism").exists())
                    self.assertFalse((fixture.root / "install/.photoprism.lock").exists())

    def test_disk_budget_same_device_different_device_and_db_copy_size(self):
        # 1. Same device (default): requires SUM = 512 (scratch) + 1536 (/opt) = 2048 MiB
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_same_low = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            TEST_DF_AVAIL_KB=str(1800 * 1024),
        )
        self.assertNotEqual(res_same_low.returncode, 0)
        cmds_low = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
        self.assertNotIn('"apt-get"', cmds_low)
        self.assertNotIn('"curl"', cmds_low)

        # 2. Different devices (stat -c %d differs): scratch=600 MiB (>=512) and /opt=1600 MiB (>=1536) succeeds
        res_split_ok = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            TEST_STAT_SPLIT_DEV="1",
            TEST_DF_SCRATCH_AVAIL_KB=str(600 * 1024),
            TEST_DF_OPT_AVAIL_KB=str(1600 * 1024),
        )
        self.assertEqual(res_split_ok.returncode, 0, res_split_ok.stdout + res_split_ok.stderr)

        # Different devices with /opt < 1536 MiB fails before apt-get/curl
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_split_low_opt = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="261029-963b58c50",
            TEST_STAT_SPLIT_DEV="1",
            TEST_DF_SCRATCH_AVAIL_KB=str(600 * 1024),
            TEST_DF_OPT_AVAIL_KB=str(1400 * 1024),
        )
        self.assertNotEqual(res_split_low_opt.returncode, 0)
        cmds_split = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
        self.assertNotIn('"apt-get"', cmds_split)
        self.assertNotIn('"curl"', cmds_split)

        # 3. Existing DB + WAL size adds to /opt (and combined same-device) requirement on update
        # Pad index.db (20 MiB) + index.db-wal (12 MiB) = 32 MiB -> combined same-device requires 2080 MiB
        with self.db_file.open("ab") as fh:
            fh.truncate(20 * 1024 * 1024)
        with Path(str(self.db_file) + "-wal").open("wb") as fh:
            fh.truncate(12 * 1024 * 1024)

        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_db_tight = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="261029-963b58c50",
            TEST_DF_AVAIL_KB=str(2060 * 1024),
        )
        self.assertNotEqual(res_db_tight.returncode, 0)
        cmds_tight = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
        self.assertNotIn('"apt-get"', cmds_tight)
        self.assertNotIn('"curl"', cmds_tight)

        res_db_enough = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="261029-963b58c50",
            TEST_DF_AVAIL_KB=str(2100 * 1024),
        )
        self.assertEqual(res_db_enough.returncode, 0, res_db_enough.stdout + res_db_enough.stderr)
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261029-963b58c50")

    def test_options_yml_managed_key_conflicts_and_benign_keys(self):
        cfg_dir = self.data_dir / "storage/config"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        options_yml = cfg_dir / "options.yml"

        conflict_cases = [
            ("DatabaseDriver", 'DatabaseDriver: "mysql"\n'),
            ("DatabaseDriver-empty-string", 'DatabaseDriver: ""\n'),
            ("DatabaseDsn", 'DatabaseDsn: "/srv/other/index.db"\n'),
            ("DatabaseDSN", 'DatabaseDSN: "/srv/other/index.db"\n'),
            ("DatabaseServer", 'DatabaseServer: "mariadb:3306"\n'),
            ("DatabaseName", 'DatabaseName: "photoprism"\n'),
            ("HttpHost", 'HttpHost: "0.0.0.0"\n'),
            ("HttpHost-null", "HttpHost: null\n"),
            ("HttpHost-tilde", "HttpHost: ~\n"),
            ("HttpHost-empty", "HttpHost:\n"),
            ("HttpPort", "HttpPort: 2342\n"),
            ("SiteUrl", 'SiteUrl: "https://hijack.example/"\n'),
            ("AuthMode", 'AuthMode: "public"\n'),
            ("Public", "Public: true\n"),
            ("DisableTLS", "DisableTLS: false\n"),
            ("DefaultTLS", "DefaultTLS: true\n"),
            ("TLSEmail", 'TLSEmail: "admin@example.com"\n'),
            ("AdminUser", 'AdminUser: "rogueadmin"\n'),
            ("StoragePath", 'StoragePath: "/srv/other-storage"\n'),
            ("OriginalsPath", 'OriginalsPath: "/srv/other-originals"\n'),
            ("ImportPath", 'ImportPath: "/srv/other-import"\n'),
            ("flow-mapping", '{HttpPort: 2342}\n'),
            # Round-7 Opus M1: yaml.v2 base64-decodes !!binary keys into option names.
            ("binary-key", "!!binary SHR0cEhvc3Q=: 0.0.0.0\n"),
            ("binary-merge-key", "<<: {!!binary UHVibGlj: true}\n"),
            ("binary-verbatim-tag", "!<tag:yaml.org,2002:binary> QXV0aE1vZGU=: public\n"),
        ]
        try:
            import yaml as _pyyaml  # noqa: F401
            have_yaml = True
        except ImportError:
            have_yaml = False
        for label, content in conflict_cases:
            with self.subTest(case=label):
                options_yml.unlink(missing_ok=True)
                options_yml.write_text(content)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res.returncode, 0, f"expected options.yml conflict refusal for {label}")
                self.assertIn("options.yml", res.stderr)
                if have_yaml and label in ("binary-key", "binary-verbatim-tag"):
                    self.assertIn("plain strings", res.stderr)
                elif have_yaml and label == "binary-merge-key":
                    self.assertIn("merge keys", res.stderr)
                cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)
                self.assertFalse(self.app_dir.exists())

        # Symlinked options.yml must also be refused before mutation
        options_yml.unlink(missing_ok=True)
        outside = self.root / "srv/outside-options.yml"
        outside.parent.mkdir(parents=True, exist_ok=True)
        outside.write_text("Theme: grayscale\n")
        options_yml.symlink_to(outside)
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_sym = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertNotEqual(res_sym.returncode, 0)
        cmds_sym = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
        self.assertNotIn('"apt-get"', cmds_sym)
        options_yml.unlink()

        # Benign options.yml (comments, non-managed UI/worker settings, dropped non-existent AutoTls) succeeds
        options_yml.write_text(
            "# HttpPort: 2342\n"
            "Theme: grayscale\n"
            "Workers: 2\n"
            "AutoTls: true\n"
        )
        res_ok = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue(self.lock_file.exists())

    def test_config_dir_resolution_options_yaml_and_defaults_yml_conflicts(self):
        # 1. storage/config/options.yaml (when options.yml is absent) is inspected and symlink-validated
        cfg_dir = self.data_dir / "storage/config"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        options_yaml = cfg_dir / "options.yaml"
        options_yaml.write_text("AuthMode: public\n")
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_oyaml = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertNotEqual(res_oyaml.returncode, 0)
        self.assertIn("options.yaml", res_oyaml.stderr)
        self.assertNotIn('"apt-get"', (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else "")
        options_yaml.unlink()

        outside = self.root / "srv/outside-yaml.yaml"
        outside.parent.mkdir(parents=True, exist_ok=True)
        outside.write_text("Theme: grayscale\n")
        options_yaml.symlink_to(outside)
        res_oyaml_sym = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertNotEqual(res_oyaml_sym.returncode, 0)
        options_yaml.unlink()

        # 2. storage/config/defaults.yml and defaults.yaml managed-key conflicts and symlinks refused
        for def_name in ("defaults.yml", "defaults.yaml"):
            with self.subTest(defaults_file=def_name):
                def_path = cfg_dir / def_name
                def_path.write_text('AdminPassword: "insecure"\nHttpHost: null\n')
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res_def = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res_def.returncode, 0)
                self.assertIn(def_name, res_def.stderr)
                self.assertNotIn('"apt-get"', (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else "")
                def_path.unlink()

                def_path.symlink_to(outside)
                res_def_sym = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res_def_sym.returncode, 0)
                def_path.unlink()

        # 3. Upstream ConfigPath precedence: storage/settings wins over storage/config when it exists
        settings_dir = self.data_dir / "storage/settings"
        settings_dir.mkdir(parents=True, exist_ok=True)
        (settings_dir / "options.yml").write_text("Public: true\n")
        res_settings = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertNotEqual(res_settings.returncode, 0)
        self.assertIn("settings/options.yml", res_settings.stderr)
        (settings_dir / "options.yml").unlink()

        (settings_dir / "defaults.yaml").write_text("DefaultTLS: true\n")
        res_settings_def = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertNotEqual(res_settings_def.returncode, 0)
        self.assertIn("settings/defaults.yaml", res_settings_def.stderr)
        (settings_dir / "defaults.yaml").unlink()

        # 4. PHOTOPRISM_CONFIG_PATH takes highest precedence over storage/settings and storage/config
        custom_cfg = self.root / "srv/custom-pp-cfg"
        custom_cfg.mkdir(parents=True, exist_ok=True)
        (custom_cfg / "options.yaml").write_text("TLSEmail: admin@example.com\n")
        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)
        self.env_file.write_text(f"PHOTOPRISM_CONFIG_PATH={custom_cfg}\n")
        res_custom = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertNotEqual(res_custom.returncode, 0)
        self.assertIn("custom-pp-cfg/options.yaml", res_custom.stderr)

        # Benign defaults.yml in custom config dir passes AND .af-defaults.yml prevents fallback
        (custom_cfg / "options.yaml").unlink()
        (custom_cfg / "defaults.yml").write_text("Theme: grayscale\n")
        res_ok = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        migs = [json.loads(line) for line in (self.root / "migrations.jsonl").read_text().splitlines()]
        self.assertEqual(migs[-1]["defaults_yaml_loaded"], str(self.app_dir / ".af-defaults.yml"))

    def test_fallback_yaml_parser_fail_closed(self):
        cfg_dir = self.data_dir / "storage/config"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        options_yml = cfg_dir / "options.yml"

        # Managed keys (including null/~/empty/"" and uniform root indentation) must be refused
        managed_cases = [
            ("indented-null", "---\n  Theme: dark\n  HttpHost: null\n"),
            ("indented-tilde", "  HttpHost: ~\n"),
            ("indented-empty", "  HttpHost:\n"),
            ("empty-string", 'DatabaseDriver: ""\n'),
            ("auth-mode", "AuthMode: public\n"),
            ("public-bool", "Public: true\n"),
            ("default-tls", "DefaultTLS: true\n"),
            ("tls-email", "TLSEmail: admin@example.com\n"),
            ("quoted-key", '"HttpPort": 2342\n'),
        ]
        for label, content in managed_cases:
            with self.subTest(fallback_managed=label):
                options_yml.write_text(content)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d", AF_TEST_NO_PYYAML="1")
                self.assertNotEqual(res.returncode, 0, f"fallback parser must refuse {label}")
                self.assertIn("AetherFlow-managed", res.stderr)
                self.assertNotIn('"apt-get"', (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else "")

        # Unsupported YAML constructs must FAIL CLOSED with clear error messages (never silently ignored)
        fail_closed_cases = [
            ("flow-mapping-root", "{Theme: dark}\n"),
            ("flow-mapping-conflict", "{HttpPort: 2342}\n"),
            ("flow-mapping-value", "Theme: {name: dark}\n"),
            ("anchor", "base: &b\n  Theme: dark\n"),
            ("alias", "Theme: *alias\n"),
            ("merge-key", "<<: *base\n"),
            ("block-scalar-literal", "Theme: |\n  dark\n"),
            ("block-scalar-folded", "Theme: >-\n  dark\n"),
            ("tab-indent", "\tTheme: dark\n"),
            ("tab-value", "Theme:\tdark\n"),
            ("non-mapping-sequence", "- item1\n- item2\n"),
            ("non-mapping-scalar", "just a plain string\n"),
            ("non-mapping-flow-seq", "[a, b]\n"),
            ("multiple-docs-sep", "Theme: dark\n---\nWorkers: 2\n"),
            ("multiple-docs-end", "---\nTheme: dark\n...\nWorkers: 2\n"),
            ("escaped-quoted-key", '"Http\\x48ost": "0.0.0.0"\n'),
            ("inconsistent-indent", "  Theme: dark\nWorkers: 2\n"),
            ("explicit-key", "? HttpPort\n: 2342\n"),
            ("multiline-continuation", "Theme: dark\n  extra: 1\n"),
            ("sequence-after-colon", "Theme: - dark\n"),
            ("junk-after-quoted", "Theme: 'dark' extra\n"),
            ("anchor-in-nested-sequence", "TrustedProxies:\n  - &p 127.0.0.1\n"),
            ("multiline-flow-seq", "Theme: [\n  dark]\n"),
            ("lone-cr-line-break", "Theme: dark\rHttpHost: 0.0.0.0\n"),
            ("nested-flow-seq-start", "TrustedProxies:\n  - [127.0.0.1]\n"),
        ]
        for label, content in fail_closed_cases:
            with self.subTest(fallback_fail_closed=label):
                options_yml.write_text(content)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d", AF_TEST_NO_PYYAML="1")
                self.assertNotEqual(res.returncode, 0, f"fallback parser must fail closed on {label}")
                self.assertIn("without PyYAML", res.stderr)
                self.assertNotIn('"apt-get"', (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else "")
                self.assertFalse(self.app_dir.exists())

        # Shared pre-scan cases (enforced before BOTH PyYAML and fallback parsers):
        prescan_cases = [
            ("nbsp-comment-flow-seq", "  \u00a0#x: [\nTheme:\n  a]\n  SiteUrl: http://evil.example/\n  AuthMode: public\n  Public: true\n  HttpHost: 0.0.0.0\n"),
            ("ideographic-space", "Theme: dark\u3000# c\n"),
            ("nel-line-break", "Theme: dark\u0085HttpHost: 0.0.0.0\n"),
            ("zero-width-space-mid-doc", "Theme: dark\nWorkers: 2\u200b\n"),
            ("word-joiner-mid-doc", "Theme: da\u2060rk\n"),
            ("bom-mid-doc", "Theme: da\ufeffrk\n"),
            ("del-char", "Theme: da\x7frk\n"),
            ("c1-char", "Theme: da\x90rk\n"),
        ]
        for label, content in prescan_cases:
            with self.subTest(prescan_fallback=label):
                options_yml.write_text(content)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d", AF_TEST_NO_PYYAML="1")
                self.assertNotEqual(res.returncode, 0, f"shared prescan must refuse {label}")
                self.assertIn("Unsupported character", res.stderr)
                self.assertNotIn('"apt-get"', (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else "")
                self.assertFalse(self.app_dir.exists())

        # Group/world-writable options files are refused (with or without PyYAML).
        options_yml.write_text("Theme: dark\n")
        options_yml.chmod(0o666)
        res_ww = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertNotEqual(res_ww.returncode, 0)
        self.assertIn("group/world-writable", res_ww.stderr)
        self.assertFalse(self.app_dir.exists())
        options_yml.chmod(0o644)

        # Benign YAML with leading '---', comments, uniform root indentation, nested block list and
        # plain scalars containing apostrophes, '&', '*' and '!' (UI-settable captions) succeeds.
        options_yml.write_text(
            "# leading comment\n"
            "---\n"
            "  Theme: grayscale # inline comment\n"
            "  Workers: 2\n"
            "  SiteCaption: John's Photos\n"
            "  SiteDescription: Family & friends *with* pets!\n"
            "  SiteAuthor: 'O''Brien'\n"
            "  TrustedProxies:\n"
            "    - 127.0.0.1\n"
            "...\n"
            "# trailing comment\n"
        )
        res_ok = self.run_script("install", TEST_VERSION="261007-65faaae5d", AF_TEST_NO_PYYAML="1")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue(self.lock_file.exists())

    def test_pyyaml_errors_redacted(self):
        # Round-7 Opus L1 + Round-9 Gemini M5 / Opus N1: PyYAML parse errors must report ONLY
        # exception type + line/column (never exc.problem, which echoes !Secret / *Secret tokens).
        try:
            import yaml as _pyyaml  # noqa: F401
        except ImportError:
            self.skipTest("PyYAML is required to verify PyYAML error redaction")

        cfg_dir = self.data_dir / "storage/config"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        options_yml = cfg_dir / "options.yml"
        secret_cases = [
            ("scanner-error", 'Theme: dark\nDatabasePassword: "NeverLogYamlSecret55!\n  : [\n', "NeverLogYamlSecret55"),
            ("custom-tag-secret", "Theme: !SecretYamlTagToken99 dark\n", "SecretYamlTagToken99"),
            ("undefined-alias-secret", "Theme: *SecretYamlAliasToken99\n", "SecretYamlAliasToken99"),
        ]
        for label, content, secret in secret_cases:
            with self.subTest(redaction_case=label):
                options_yml.write_text(content)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("Invalid YAML", res.stderr)
                self.assertRegex(res.stderr, r"\(line \d+, column \d+\)")
                self.assertNotIn(secret, res.stdout + res.stderr)
                self.assertFalse(self.app_dir.exists())
        options_yml.unlink(missing_ok=True)

    def test_pyyaml_errors_redacted_and_env_file_systemd_parity(self):
        # Round-7 Opus L2 + Round-9 strict env subset: dangerous lines systemd would merge or
        # misparse are refused pre-mutation, while clean strict-subset lines are accepted.
        cases = [
            ("unclosed-double-quote", 'PHOTOPRISM_SITE_CAPTION="My Photos\nPHOTOPRISM_WORKERS=2\n', "Unbalanced quote"),
            ("unclosed-single-quote", "PHOTOPRISM_SITE_CAPTION='My Photos\nPHOTOPRISM_WORKERS=2\n", "Unbalanced quote"),
            ("trailing-backslash", "PHOTOPRISM_SITE_CAPTION=My Photos\\\nPHOTOPRISM_WORKERS=2\n", "line continuation"),
            ("comment-backslash", "# note \\\nPHOTOPRISM_WORKERS=2\n", "comment ending in a backslash"),
            ("semicolon-comment-backslash", "; note \\\nPHOTOPRISM_WORKERS=2\n", "comment ending in a backslash"),
            ("form-feed", "PHOTOPRISM_SITE_CAPTION=a\x0cPHOTOPRISM_WORKERS=2\n", "line-separator"),
        ]
        for label, content, message in cases:
            with self.subTest(env_case=label):
                self.env_file.parent.mkdir(parents=True, exist_ok=True)
                self.env_file.write_text(content)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res.returncode, 0, f"installer must refuse {label}")
                self.assertIn(message, res.stderr)
                cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                self.assertNotIn('"apt-get"', cmds)
                self.assertFalse(self.app_dir.exists())

        # Clean strict-subset env lines (single-segment quotes, unquoted, '#' and ';' comments, CRLF) succeed.
        self.env_file.write_text(
            "; semicolon comment preserved\r\n"
            "# hash comment preserved\n"
            'PHOTOPRISM_SITE_CAPTION="My Best Photos"\n'
            "PHOTOPRISM_SITE_AUTHOR='O Brien'\n"
            "PHOTOPRISM_SITE_DESCRIPTION=plain_desc_no_escapes\r\n"
        )
        res_ok = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        rewritten = self.env_file.read_text()
        self.assertIn("; semicolon comment preserved", rewritten)
        self.assertIn('PHOTOPRISM_SITE_CAPTION="My Best Photos"', rewritten)
        self.assertIn("PHOTOPRISM_SITE_AUTHOR='O Brien'", rewritten)

    def test_dsn_hash_whitespace_forbidden_roots_and_export_env_lines(self):
        # Verify docs mention singular storage backup and managed .af-defaults.yml
        docs_text = (ROOT / "docs/photoprism.md").read_text()
        self.assertIn("backup, users", docs_text)
        self.assertIn("/opt/photoprism/.af-defaults.yml", docs_text)

        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)

        # 1. Installer rejects '#' in DSN, leading/trailing whitespace in DSN path, shared roots, and 'export KEY='
        installer_bad_cases = [
            ("dsn-hash-frag", f"PHOTOPRISM_DATABASE_DSN=file:{self.root / 'srv/pp/index.db'}#frag\n"),
            ("dsn-query-hash-frag", f"PHOTOPRISM_DATABASE_DSN=file:{self.root / 'srv/pp/index.db'}?mode=rwc#frag\n"),
            ("dsn-bare-hash", f"PHOTOPRISM_DATABASE_DSN={self.root / 'srv/pp/index#1.db'}\n"),
            ("dsn-file-leading-space", f"PHOTOPRISM_DATABASE_DSN=file: {self.root / 'srv/pp/index.db'}\n"),
            ("dsn-file-trailing-space", f"PHOTOPRISM_DATABASE_DSN=file:{self.root / 'srv/pp/index.db'} ?_busy_timeout=5000\n"),
            ("dsn-quoted-outer-spaces", f'PHOTOPRISM_DATABASE_DSN=" {self.root / "srv/pp/index.db"} "\n'),
            ("forbidden-root-srv", f"PHOTOPRISM_STORAGE_PATH={self.root / 'srv'}\n"),
            ("forbidden-root-var-www", f"PHOTOPRISM_ORIGINALS_PATH={self.root / 'var/www'}\n"),
            ("forbidden-root-data", f"PHOTOPRISM_IMPORT_PATH={self.root / 'data'}\n"),
            ("export-env-workers", "export PHOTOPRISM_WORKERS=2\n"),
            ("export-env-storage", f"export PHOTOPRISM_STORAGE_PATH={self.root / 'srv/exported-storage'}\n"),
            ("storage-leading-space-quoted", f'PHOTOPRISM_STORAGE_PATH=" {self.root / "srv/pp-storage"}"\n'),
            ("originals-trailing-space-quoted", f'PHOTOPRISM_ORIGINALS_PATH="{self.root / "srv/pp-orig"} "\n'),
            ("config-leading-space-quoted", f'PHOTOPRISM_CONFIG_PATH=" {self.root / "srv/pp-cfg"}"\n'),
            ("storage-under-tmp", f"PHOTOPRISM_STORAGE_PATH={self.root / 'tmp/pp'}\n"),
            ("import-under-var-tmp", f"PHOTOPRISM_IMPORT_PATH={self.root / 'var/tmp/pp'}\n"),
            ("config-under-run", f"PHOTOPRISM_CONFIG_PATH={self.root / 'run/pp'}\n"),
            ("originals-under-proc", "PHOTOPRISM_ORIGINALS_PATH=/proc/pp\n"),
        ]
        for label, content in installer_bad_cases:
            with self.subTest(installer_reject=label):
                self.env_file.write_text(content)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res.returncode, 0, f"installer must reject {label}")
                if label.startswith("export-"):
                    self.assertIn("EnvironmentFile=", res.stderr)
                cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)
                self.assertFalse(self.app_dir.exists())

        # 1b. Installer preflight never echoes PHOTOPRISM_DATABASE_DSN (it may embed credentials).
        dsn_secret = "NeverLogInstallerDsnSecret77!"
        for label, dsn in [
            ("mysql-style", f"photoprism:{dsn_secret}@tcp(127.0.0.1:3306)/photoprism"),
            ("postgres-uri", f"postgres://photoprism:{dsn_secret}@db.local:5432/photoprism"),
            ("sqlite-uri-hash", f"file:{self.root / 'srv/pp/index.db'}?_auth_pass={dsn_secret}#frag"),
            # Rejected later by validate_abs_path (metacharacter, '..', volatile and managed roots).
            ("sqlite-percent", f"file:{self.root / 'srv/pp'}/NeverLogDsnPath88%20x/index.db"),
            ("sqlite-dotdot", f"{self.root / 'srv/pp'}/../NeverLogDsnPath88/index.db"),
            ("sqlite-tmp", f"{self.root / 'tmp'}/NeverLogDsnPath88/index.db"),
            ("sqlite-managed", f"{self.root / 'etc/photoprism'}/NeverLogDsnPath88/index.db"),
        ]:
            with self.subTest(installer_dsn_redacted=label):
                self.env_file.write_text(f"PHOTOPRISM_DATABASE_DSN={dsn}\n")
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res.returncode, 0)
                self.assertNotIn(dsn_secret, res.stdout + res.stderr)
                self.assertNotIn("NeverLogDsnPath88", res.stdout + res.stderr)
                self.assertFalse(self.app_dir.exists())

        # 2. Remover DELETE_DATA=true warns-and-ignores 'export KEY=' (without leaking secret values),
        # rejects '#' and leading/trailing whitespace in DSNs, and mentions 'non-absolute' for relative paths.
        secret_leak_sentinel = "NeverLogExportedAuthSecret999!"
        export_ext = self.root / "srv/exported-ext-storage"
        for label, env_content, expected_substr in [
            (
                "remover-export",
                f"export PHOTOPRISM_STORAGE_PATH={export_ext}\nexport PHOTOPRISM_AUTH_SECRET={secret_leak_sentinel}\n",
                "Ignoring unsupported shell 'export' syntax",
            ),
            (
                "remover-dsn-hash",
                f"PHOTOPRISM_DATABASE_DSN=file:{self.root / 'srv/pp/index.db'}#frag\n",
                "Ignoring invalid PhotoPrism path",
            ),
            (
                "remover-dsn-leading-ws",
                f"PHOTOPRISM_DATABASE_DSN=file: {self.root / 'srv/pp/index.db'}\n",
                "Ignoring invalid PhotoPrism path",
            ),
            (
                "remover-dsn-trailing-ws",
                f"PHOTOPRISM_DATABASE_DSN=file:{self.root / 'srv/pp/index.db'} ?mode=rwc\n",
                "Ignoring invalid PhotoPrism path",
            ),
            (
                "remover-path-leading-ws",
                f'PHOTOPRISM_STORAGE_PATH=" {self.root / "srv/ext-ws-storage"}"\n',
                "Ignoring invalid PhotoPrism path",
            ),
            (
                "remover-relative-path",
                "PHOTOPRISM_STORAGE_PATH=relative/storage\n",
                "non-absolute",
            ),
            (
                "remover-dsn-credentials-redacted",
                f"PHOTOPRISM_DATABASE_DSN=photoprism:{secret_leak_sentinel}@tcp(127.0.0.1:3306)/photoprism\n",
                "PHOTOPRISM_DATABASE_DSN=(value redacted)",
            ),
        ]:
            with self.subTest(remover_case=label):
                etc_dir.mkdir(parents=True, exist_ok=True)
                etc_dir.chmod(0o750)
                self.env_file.write_text(env_content)
                rem = self.run_script("remove", DELETE_DATA="true")
                self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
                self.assertIn(expected_substr, rem.stdout)
                self.assertNotIn("Left operator-relocated external PhotoPrism path untouched", rem.stdout)
                self.assertNotIn(secret_leak_sentinel, rem.stdout + rem.stderr)

    def test_stale_stage_dirs_purged_empty_env_keys_normalized_logfile_and_docs(self):
        # 1. Docs must document `photoprism passwd <username>`
        docs_text = (ROOT / "docs/photoprism.md").read_text()
        self.assertIn("/opt/photoprism/bin/photoprism passwd <username>", docs_text)

        # 2. Symlinked stale staging path under /opt is refused without touching its target
        opt_dir = self.root / "opt"
        victim = self.root / "srv/victim-stage-target"
        victim.mkdir(parents=True, exist_ok=True)
        (victim / "keep.txt").write_text("untouched")
        bad_stage_link = opt_dir / ".photoprism-stage.symlink1"
        bad_stage_link.symlink_to(victim)
        res_sym_stage = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertNotEqual(res_sym_stage.returncode, 0)
        self.assertEqual((victim / "keep.txt").read_text(), "untouched")
        bad_stage_link.unlink()

        # 3. Stale staging directory under /opt is purged under lock; empty path keys in retained env are dropped/re-defaulted
        stale_stage = opt_dir / ".photoprism-stage.ab12cd"
        (stale_stage / "bin").mkdir(parents=True, exist_ok=True)
        (stale_stage / "bin/photoprism").write_text("stale")

        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)
        self.env_file.write_text(
            "PHOTOPRISM_STORAGE_PATH=\n"
            'PHOTOPRISM_ORIGINALS_PATH=""\n'
            "PHOTOPRISM_IMPORT_PATH=\n"
            "PHOTOPRISM_DATABASE_DSN=\n"
            "PHOTOPRISM_DATABASE_DRIVER=\n"
            "PHOTOPRISM_WORKERS=4\n"
        )

        # 4. External LOGFILE override is honored by both installer and remover
        (self.root / "var/log/aetherflow/install-photoprism.log").unlink(missing_ok=True)
        (self.root / "var/log/aetherflow/remove-photoprism.log").unlink(missing_ok=True)
        custom_install_log = self.root / "var/log/aetherflow/custom-install-pp.log"
        res_ok = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            LOGFILE=str(custom_install_log),
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertFalse(stale_stage.exists(), "stale /opt/.photoprism-stage.* dir should be purged")
        self.assertTrue(custom_install_log.exists(), "installer should honor caller LOGFILE")
        self.assertFalse((self.root / "var/log/aetherflow/install-photoprism.log").exists())

        cfg = self.parse_env_file()
        self.assertEqual(cfg["PHOTOPRISM_STORAGE_PATH"], str(self.data_dir / "storage"))
        self.assertEqual(cfg["PHOTOPRISM_ORIGINALS_PATH"], str(self.data_dir / "originals"))
        self.assertEqual(cfg["PHOTOPRISM_IMPORT_PATH"], str(self.data_dir / "import"))
        self.assertEqual(cfg["PHOTOPRISM_DATABASE_DRIVER"], "sqlite")
        self.assertEqual(cfg["PHOTOPRISM_WORKERS"], "4")
        self.assertNotIn("PHOTOPRISM_DATABASE_DSN", cfg)
        env_raw = self.env_file.read_text()
        self.assertNotIn("PHOTOPRISM_STORAGE_PATH=\n", env_raw)
        self.assertNotIn("stale-old-storage", env_raw)

        custom_remove_log = self.root / "var/log/aetherflow/custom-remove-pp.log"
        res_rem = self.run_script("remove", DELETE_DATA="true", LOGFILE=str(custom_remove_log))
        self.assertEqual(res_rem.returncode, 0, res_rem.stdout + res_rem.stderr)
        self.assertTrue(custom_remove_log.exists(), "remover should honor caller LOGFILE")
        self.assertFalse((self.root / "var/log/aetherflow/remove-photoprism.log").exists())

    def test_double_slash_path_and_dsn_bypass_rejected_in_installer_and_remover(self):
        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)

        # Note: use literal '//' prefixes (both unrewritten and root-prefixed) to exercise POSIX normpath('//...') bypass.
        bad_double_slash_cases = [
            ("storage-double-slash-opt", f"PHOTOPRISM_STORAGE_PATH=/{self.app_dir / 'storage'}\n"),
            ("originals-double-slash-home", f"PHOTOPRISM_ORIGINALS_PATH=/{self.root / 'home/alice/photos'}\n"),
            ("import-double-slash-etc", "PHOTOPRISM_IMPORT_PATH=//etc/passwd\n"),
            ("config-double-slash-etc", "PHOTOPRISM_CONFIG_PATH=//etc/photoprism/cfg\n"),
            ("dsn-double-slash-etc", f"PHOTOPRISM_DATABASE_DSN=/{etc_dir / 'index.db'}\n"),
            ("dsn-file-double-slash-etc", "PHOTOPRISM_DATABASE_DSN=file://etc/photoprism/index.db\n"),
            ("dsn-file-host-authority", "PHOTOPRISM_DATABASE_DSN=file://host/srv/pp/index.db\n"),
            ("dsn-file-quad-slash", f"PHOTOPRISM_DATABASE_DSN=file:///{etc_dir / 'index.db'}\n"),
            ("storage-internal-double-slash", f"PHOTOPRISM_STORAGE_PATH={self.root / 'srv/pp'}//storage\n"),
        ]
        for label, content in bad_double_slash_cases:
            with self.subTest(installer_case=label):
                self.env_file.write_text(content)
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res.returncode, 0, f"installer must reject {label}")
                cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)
                self.assertFalse(self.app_dir.exists())

        # Valid file:/abs and file:///abs SQLite DSNs ARE accepted by the installer
        uri_db_1 = self.root / "srv/pp-uri1/custom.sqlite3"
        self.env_file.write_text(
            f"PHOTOPRISM_DATABASE_DRIVER=sqlite\nPHOTOPRISM_DATABASE_DSN=file:{uri_db_1}?_busy_timeout=5000\n"
        )
        res_uri1 = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res_uri1.returncode, 0, res_uri1.stdout + res_uri1.stderr)
        self.assertTrue(uri_db_1.exists())

        uri_db_3 = self.root / "srv/pp-uri3/custom.sqlite3"
        # uri_db_3 starts with '/', so 'file://' + str(uri_db_3) == 'file:///...'
        dsn_triple = f"file://{uri_db_3}?_busy_timeout=5000"
        self.assertTrue(dsn_triple.startswith("file:///"))
        self.env_file.write_text(
            f"PHOTOPRISM_DATABASE_DRIVER=sqlite\nPHOTOPRISM_DATABASE_DSN={dsn_triple}\n"
        )
        res_uri3 = self.run_script("install", AF_PACKAGE_ACTION="reinstall", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res_uri3.returncode, 0, res_uri3.stdout + res_uri3.stderr)
        self.assertTrue(uri_db_3.exists())

        # Remover DELETE_DATA=true must reject/ignore '//' and 'file://etc/...' paths (never falsely report
        # them as untouched external paths), while reporting valid file:///... external DBs and recognizing
        # file:///var/lib/photoprism/... as internal.
        ext_import = self.root / "srv/ext-import-keep"
        ext_import.mkdir(parents=True, exist_ok=True)
        (ext_import / "sample.jpg").write_text("keep")

        self.env_file.write_text(
            f"PHOTOPRISM_STORAGE_PATH=/{self.data_dir / 'storage'}\n"
            f"PHOTOPRISM_ORIGINALS_PATH=/{self.root / 'home/alice/photos'}\n"
            f"PHOTOPRISM_IMPORT_PATH={ext_import}\n"
            "PHOTOPRISM_DATABASE_DSN=file://etc/photoprism/index.db\n"
        )
        rem = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        self.assertIn(f"Left operator-relocated external PhotoPrism path untouched (remove manually if no longer needed): PHOTOPRISM_IMPORT_PATH={ext_import}", rem.stdout)
        self.assertNotIn("Left operator-relocated external PhotoPrism path untouched (remove manually if no longer needed): PHOTOPRISM_STORAGE_PATH=", rem.stdout)
        self.assertNotIn("Left operator-relocated external PhotoPrism path untouched (remove manually if no longer needed): PHOTOPRISM_ORIGINALS_PATH=", rem.stdout)
        self.assertNotIn("Left operator-relocated external PhotoPrism path untouched (remove manually if no longer needed): PHOTOPRISM_DATABASE_DSN=", rem.stdout)
        self.assertIn("Ignoring invalid PhotoPrism path in photoprism.env", rem.stdout)
        self.assertEqual((ext_import / "sample.jpg").read_text(), "keep")

        # Remover recognizes valid file:///... external DSN as external and file:///var/lib/photoprism/... as internal
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)
        self.env_file.write_text(f"PHOTOPRISM_DATABASE_DSN={dsn_triple}\n")
        rem_ext_dsn = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(rem_ext_dsn.returncode, 0, rem_ext_dsn.stdout + rem_ext_dsn.stderr)
        self.assertIn(f"Left operator-relocated external PhotoPrism path untouched (remove manually if no longer needed): PHOTOPRISM_DATABASE_DSN={uri_db_3}", rem_ext_dsn.stdout)

        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)
        self.env_file.write_text(f"PHOTOPRISM_DATABASE_DSN=file://{self.db_file}\n")
        rem_int_dsn = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(rem_int_dsn.returncode, 0, rem_int_dsn.stdout + rem_int_dsn.stderr)
        self.assertNotIn("PHOTOPRISM_DATABASE_DSN=", rem_int_dsn.stdout)

    def _reset_install_state(self):
        for path in (
            self.app_dir,
            self.data_dir,
            self.root / "etc/photoprism",
        ):
            if path.is_symlink() or path.is_file():
                path.unlink()
            elif path.is_dir():
                shutil.rmtree(path)
        for path in (
            self.unit_file,
            self.lock_file,
            self.root / "users/photoprism",
            self.root / "commands.jsonl",
            self.root / "migrations.jsonl",
            self.root / "runuser-inspect.jsonl",
            self.root / "readiness-urls.log",
            self.root / "active-af-photoprism.service",
            self.root / "enabled-af-photoprism.service",
            self.root / "restart-failed-once",
        ):
            path.unlink(missing_ok=True)
        for bak in (self.root / "opt").glob("photoprism.af-backup.*"):
            shutil.rmtree(bak, ignore_errors=True)

    def test_fresh_install_rollback_keeps_user_when_migrate_writes_init_files(self):
        # Fresh install failing at readiness (and separately at migration) AFTER migrate wrote
        # upstream init files (storage/serial, storage/cache/.ppignore) must keep the newly created
        # system user (never calling userdel/groupdel while files it owns remain), emit the
        # "Keeping the 'photoprism' system user" warning, remove the app tree, and write no lock.
        for fail_mode in ("readiness", "migration"):
            with self.subTest(fail_mode=fail_mode):
                self._reset_install_state()
                res = self.run_script(
                    "install",
                    TEST_VERSION="261007-65faaae5d",
                    TEST_FAILURE=fail_mode,
                )
                self.assertNotEqual(res.returncode, 0)
                cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
                self.assertTrue(
                    any(c[0] == "useradd" and c[-1] == "photoprism" for c in cmds),
                    f"expected useradd photoprism on fresh install ({fail_mode})",
                )
                self.assertFalse(
                    any(c[0] in ("userdel", "groupdel") for c in cmds),
                    f"must not purge system user while owned init files remain ({fail_mode}): {cmds}",
                )
                self.assertTrue((self.root / "users/photoprism").exists())
                self.assertIn("Keeping the 'photoprism' system user", res.stderr)
                self.assertTrue((self.data_dir / "storage/serial").is_file())
                self.assertTrue((self.data_dir / "storage/cache/.ppignore").is_file())
                self.assertFalse(self.app_dir.exists())
                self.assertFalse(self.unit_file.exists())
                self.assertFalse(self.env_file.exists())
                self.assertFalse((self.root / "etc/photoprism").exists())
                self.assertFalse(self.lock_file.exists())
                self.assertFalse(self.db_file.exists())
                self.assertFalse(Path(str(self.db_file) + "-wal").exists())
                self.assertFalse(Path(str(self.db_file) + "-shm").exists())
                for empty_sub in ("originals", "import", "storage/config", "storage/sidecar", "storage/albums", "storage/backup", "storage/users"):
                    self.assertFalse((self.data_dir / empty_sub).exists(), f"empty dir {empty_sub} should be rmdir'd")
                self.assertFalse(list((self.root / "opt").glob("photoprism.af-backup.*/.af-archive-pending")))

    def test_failed_fresh_install_preserves_preexisting_user_data_and_empty_dirs(self):
        # When the photoprism user and /var/lib/photoprism (with pre-existing data and pre-existing
        # empty directories) already exist prior to a failed fresh install, rollback must NEVER
        # purge the pre-existing user, and must leave pre-existing data and pre-existing empty dirs
        # untouched while still cleaning up newly created empty dirs, app tree, env, unit, and DB.
        for no_init_files in ("1", "0"):
            with self.subTest(no_init_files=no_init_files):
                self._reset_install_state()
                (self.root / "users/photoprism").touch()
                (self.data_dir / "originals").mkdir(parents=True, exist_ok=True)
                (self.data_dir / "originals/existing-photo.jpg").write_text("precious-existing-photo")
                (self.data_dir / "operator-sentinel.txt").write_text("operator-owned")
                preexisting_import = self.data_dir / "import"
                preexisting_import.mkdir(parents=True, exist_ok=True)
                preexisting_albums = self.data_dir / "storage/albums"
                preexisting_albums.mkdir(parents=True, exist_ok=True)
                preexisting_custom_empty = self.data_dir / "operator-empty-dir"
                preexisting_custom_empty.mkdir(parents=True, exist_ok=True)

                res = self.run_script(
                    "install",
                    TEST_VERSION="261007-65faaae5d",
                    TEST_FAILURE="readiness",
                    TEST_MIGRATE_NO_INIT_FILES=no_init_files,
                )
                self.assertNotEqual(res.returncode, 0)
                cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
                self.assertFalse(any(c[0] == "useradd" for c in cmds))
                self.assertFalse(any(c[0] in ("userdel", "groupdel") for c in cmds))
                self.assertTrue((self.root / "users/photoprism").exists())
                self.assertNotIn("Keeping the 'photoprism' system user", res.stderr)

                # Pre-existing data and pre-existing empty directories remain untouched
                self.assertEqual((self.data_dir / "originals/existing-photo.jpg").read_text(), "precious-existing-photo")
                self.assertEqual((self.data_dir / "operator-sentinel.txt").read_text(), "operator-owned")
                self.assertTrue(preexisting_import.is_dir())
                self.assertTrue(preexisting_albums.is_dir())
                self.assertTrue(preexisting_custom_empty.is_dir())

                # Newly created empty directories, app tree, unit, env, DB, and lock are cleaned up
                for created_sub in ("storage/backup", "storage/users", "storage/sidecar"):
                    self.assertFalse((self.data_dir / created_sub).exists(), f"newly created empty dir {created_sub} should be removed")
                self.assertFalse(self.app_dir.exists())
                self.assertFalse(self.unit_file.exists())
                self.assertFalse(self.env_file.exists())
                self.assertFalse((self.root / "etc/photoprism").exists())
                self.assertFalse(self.lock_file.exists())
                self.assertFalse(self.db_file.exists())

    def test_fresh_install_rollback_purges_user_and_dirs_when_migrate_writes_nothing_extra(self):
        # Happy rollback path: when migrate writes only index.db(-wal/-shm) (rolled back by
        # restore_configured_database) and no extra init files, every created directory is empty,
        # all created directories are removed, and the newly created photoprism system user IS purged.
        self._reset_install_state()
        res = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            TEST_FAILURE="readiness",
            TEST_MIGRATE_NO_INIT_FILES="1",
        )
        self.assertNotEqual(res.returncode, 0)
        cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
        self.assertTrue(any(c[0] == "useradd" and c[-1] == "photoprism" for c in cmds))
        self.assertTrue(any(c[0] == "userdel" and c[-1] == "photoprism" for c in cmds))
        self.assertFalse((self.root / "users/photoprism").exists())
        self.assertFalse(self.data_dir.exists())
        self.assertFalse((self.root / "etc/photoprism").exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertNotIn("Keeping the 'photoprism' system user", res.stderr)
        self.assertFalse(list((self.root / "opt").glob("photoprism.af-backup.*/.af-archive-pending")))

    def test_fresh_install_rollback_keeps_user_when_created_dir_swapped_for_symlink(self):
        # Lead r7: the rollback walker must never follow a symlink the service user planted in place
        # of a newly created directory: the victim directory stays untouched, the symlink is reported
        # as remaining, and the new system user is kept instead of being purged.
        for rel in ("albums", "sidecar"):
            with self.subTest(rel=rel):
                self._reset_install_state()
                victim = self.root / "victim-outside"
                if victim.exists():
                    shutil.rmtree(victim)
                (victim / "empty-child").mkdir(parents=True)
                res = self.run_script(
                    "install",
                    TEST_VERSION="261007-65faaae5d",
                    TEST_FAILURE="readiness",
                    TEST_MIGRATE_NO_INIT_FILES="1",
                    TEST_MIGRATE_SYMLINK_DIR=rel,
                    TEST_MIGRATE_SYMLINK_TARGET=str(victim),
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertTrue((victim / "empty-child").is_dir(), "victim directory content must survive")
                cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
                self.assertTrue(any(c[0] == "useradd" and c[-1] == "photoprism" for c in cmds))
                self.assertFalse(any(c[0] in ("userdel", "groupdel") for c in cmds), cmds)
                self.assertTrue((self.root / "users/photoprism").exists())
                self.assertIn("Keeping the 'photoprism' system user", res.stderr)
                self.assertFalse(self.lock_file.exists())

    def test_af_test_no_pyyaml_guard_ignores_unset_or_system_test_root(self):
        try:
            import yaml as _pyyaml  # noqa: F401
        except ImportError:
            self.skipTest("PyYAML is required to verify AF_TEST_NO_PYYAML guard")

        # Part A: Extract and test the exact parse_yaml_fallback + parse_options_mapping snippet
        # from the unrewritten installer so literal system roots (/, /etc, /var, /var/lib, ...)
        # are exercised directly.
        installer_src = (ROOT / "packages/package/install/installpackage-photoprism").read_text()
        start_marker = "def parse_yaml_fallback(text, yaml_path):"
        end_marker = "\nfor yaml_path in yaml_paths:"
        start_idx = installer_src.index(start_marker)
        end_idx = installer_src.index(end_marker, start_idx)
        snippet = installer_src[start_idx:end_idx]

        ns = {"os": os, "posixpath": __import__("posixpath"), "re": re}
        exec(compile(snippet, "installpackage-photoprism:parse_options_mapping", "exec"), ns)
        parse_options_mapping = ns["parse_options_mapping"]

        flow_yaml = "Theme: {a: 1}\n"
        fixture_yaml_path = str(self.data_dir / "storage/config/options.yml")
        system_yaml_path = "/var/lib/photoprism/storage/config/options.yml"

        orig_env = {k: os.environ.get(k) for k in ("AF_TEST_NO_PYYAML", "TEST_ROOT", "AF_FIXTURE_ROOT")}
        try:
            no_activate_cases = [
                ("unset-both", None, None, fixture_yaml_path),
                ("empty-both", "", "", fixture_yaml_path),
                ("test-root-slash", "/", None, fixture_yaml_path),
                ("test-root-triple-slash", "///", None, fixture_yaml_path),
                ("test-root-double-slash", "//", None, fixture_yaml_path),
                ("test-root-etc", "/etc", None, "/etc/photoprism/options.yml"),
                ("test-root-opt", "/opt", None, "/opt/photoprism/options.yml"),
                ("test-root-srv", "/srv", None, "/srv/photoprism/options.yml"),
                ("test-root-usr", "/usr", None, "/usr/local/options.yml"),
                ("test-root-var", "/var", None, system_yaml_path),
                ("test-root-var-lib", "/var/lib", None, system_yaml_path),
                ("test-root-var-lib-dotdot", "/var/lib/..", None, system_yaml_path),
                ("test-root-home", "/home", None, "/home/user/options.yml"),
                ("test-root-root", "/root", None, "/root/options.yml"),
                ("test-root-data", "/data", None, "/data/photoprism/options.yml"),
                ("test-root-relative", "var/tmp/test", None, fixture_yaml_path),
                ("test-root-other-dir", "/var/tmp/some-other-fixture", None, fixture_yaml_path),
                ("fixture-root-slash", None, "/", system_yaml_path),
                ("fixture-root-var-lib", None, "/var/lib", system_yaml_path),
            ]
            for label, t_root, f_root, y_path in no_activate_cases:
                with self.subTest(snippet_guard=label):
                    os.environ["AF_TEST_NO_PYYAML"] = "1"
                    if t_root is None:
                        os.environ.pop("TEST_ROOT", None)
                    else:
                        os.environ["TEST_ROOT"] = t_root
                    if f_root is None:
                        os.environ.pop("AF_FIXTURE_ROOT", None)
                    else:
                        os.environ["AF_FIXTURE_ROOT"] = f_root
                    parsed = parse_options_mapping(flow_yaml, y_path)
                    self.assertEqual(parsed, {"Theme": {"a": 1}})

            for label, t_root, f_root in (
                ("active-via-test-root", str(self.root), None),
                ("active-via-fixture-root", None, str(self.root)),
            ):
                with self.subTest(snippet_active=label):
                    os.environ["AF_TEST_NO_PYYAML"] = "1"
                    if t_root is None:
                        os.environ.pop("TEST_ROOT", None)
                    else:
                        os.environ["TEST_ROOT"] = t_root
                    if f_root is None:
                        os.environ.pop("AF_FIXTURE_ROOT", None)
                    else:
                        os.environ["AF_FIXTURE_ROOT"] = f_root
                    with self.assertRaisesRegex(ValueError, "without PyYAML"):
                        parse_options_mapping(flow_yaml, fixture_yaml_path)
        finally:
            for k, v in orig_env.items():
                if v is None:
                    os.environ.pop(k, None)
                else:
                    os.environ[k] = v

        # Part B: End-to-end installer preflight with PyYAML available and flow mapping "Theme: {a: 1}"
        # (valid benign YAML in PyYAML, refused by fallback parser). TEST_LOW_DISK=1 exits cleanly
        # immediately after options.yml validation (before apt-get/curl) once df is invoked.
        cfg_dir = self.data_dir / "storage/config"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        options_yml = cfg_dir / "options.yml"
        options_yml.write_text(flow_yaml)

        # Positive control: valid fixture TEST_ROOT activates AF_TEST_NO_PYYAML -> fallback refuses before df
        (self.root / "commands.jsonl").unlink(missing_ok=True)
        res_fallback = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            AF_TEST_NO_PYYAML="1",
            TEST_LOW_DISK="1",
        )
        self.assertNotEqual(res_fallback.returncode, 0)
        self.assertIn("without PyYAML", res_fallback.stderr)
        cmds_fb = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()] if (self.root / "commands.jsonl").exists() else []
        self.assertFalse(any(c[0] == "df" for c in cmds_fb))

        # With TEST_ROOT unset or pointing at "/" (or AF_FIXTURE_ROOT="/"), AF_TEST_NO_PYYAML must NOT
        # activate: PyYAML accepts "Theme: {a: 1}" and execution advances to the disk-space check (df).
        for label, extra in (
            ("unset-test-root", {"TEST_ROOT": None, "AF_FIXTURE_ROOT": None}),
            ("slash-test-root", {"TEST_ROOT": "/", "AF_FIXTURE_ROOT": None}),
            ("slash-fixture-root", {"TEST_ROOT": None, "AF_FIXTURE_ROOT": "/"}),
        ):
            with self.subTest(e2e_guard=label):
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res_pyyaml = self.run_script(
                    "install",
                    TEST_VERSION="261007-65faaae5d",
                    AF_TEST_NO_PYYAML="1",
                    TEST_LOW_DISK="1",
                    **extra,
                )
                self.assertNotEqual(res_pyyaml.returncode, 0)
                self.assertNotIn("without PyYAML", res_pyyaml.stderr)
                self.assertNotIn("AetherFlow-managed", res_pyyaml.stderr)
                cmds_py = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
                self.assertTrue(
                    any(c[0] == "df" for c in cmds_py),
                    f"expected PyYAML to accept flow mapping and reach df check ({label}); stderr={res_pyyaml.stderr}",
                )

    def test_r9_options_yml_double_bom_null_docs_merge_keys_and_non_ascii_ws(self):
        cfg_dir = self.data_dir / "storage/config"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        options_yml = cfg_dir / "options.yml"

        # Test both PyYAML (when available) and fallback parser on every shared r9 YAML rule.
        try:
            import yaml as _pyyaml  # noqa: F401
            parser_modes = (("pyyaml", None), ("fallback", "1"))
        except ImportError:
            parser_modes = (("fallback", "1"),)

        # 1. Double BOM, mid-doc BOM (single-rule), control chars, and non-ASCII whitespace refused on BOTH paths.
        prescan_refusals = [
            ("double-bom-comment-bypass", "\ufeff\ufeff#HttpHost: 0.0.0.0\n"),
            ("double-bom-benign", "\ufeff\ufeffTheme: dark\n"),
            ("bom-mid-doc-single-rule", "Theme: da\ufeffrk\n"),
            ("nbsp-pyyaml-and-fallback", "Theme: dark\u00a0\n"),
            ("ideographic-space", "Theme: dark\u3000\n"),
            ("nel-u0085", "Theme: dark\u0085Workers: 2\n"),
            ("line-sep-u2028", "Theme: dark\u2028Workers: 2\n"),
            ("para-sep-u2029", "Theme: dark\u2029Workers: 2\n"),
            ("nul-char", "Theme: da\x00rk\n"),
            ("c0-bell", "Theme: da\x07rk\n"),
            ("del-char", "Theme: da\x7frk\n"),
            ("c1-char", "Theme: da\x90rk\n"),
        ]
        for mode_label, no_pyyaml in parser_modes:
            for label, content in prescan_refusals:
                with self.subTest(mode=mode_label, prescan=label):
                    options_yml.write_text(content, encoding="utf-8")
                    (self.root / "commands.jsonl").unlink(missing_ok=True)
                    res = self.run_script(
                        "install",
                        TEST_VERSION="261007-65faaae5d",
                        AF_TEST_NO_PYYAML=no_pyyaml,
                        TEST_LOW_DISK="1",
                    )
                    self.assertNotEqual(res.returncode, 0, f"{mode_label} must refuse {label}")
                    self.assertIn("Unsupported character", res.stderr)
                    cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                    self.assertNotIn('"df"', cmds)
                    self.assertFalse(self.app_dir.exists())

        # 2. Null root documents refused on BOTH parsers with the explicit null-doc message.
        null_doc_cases = [
            ("doc-start-only", "---\n"),
            ("doc-start-comment", "--- # c\n"),
            ("tilde", "~\n"),
            ("null-lower", "null\n"),
            ("null-title", "Null\n"),
            ("null-upper", "NULL\n"),
            ("doc-start-tilde", "--- ~\n"),
            ("doc-start-null", "--- null\n"),
            ("tag-null", "!!null\n"),
            ("doc-start-and-end", "---\n...\n"),
            ("doc-start-comment-and-end", "---\n# comment\n...\n"),
        ]
        for mode_label, no_pyyaml in parser_modes:
            for label, content in null_doc_cases:
                with self.subTest(mode=mode_label, null_doc=label):
                    options_yml.write_text(content, encoding="utf-8")
                    (self.root / "commands.jsonl").unlink(missing_ok=True)
                    res = self.run_script(
                        "install",
                        TEST_VERSION="261007-65faaae5d",
                        AF_TEST_NO_PYYAML=no_pyyaml,
                        TEST_LOW_DISK="1",
                    )
                    self.assertNotEqual(res.returncode, 0, f"{mode_label} must refuse null doc {label}")
                    self.assertIn("a null options.yml document resets every PhotoPrism option", res.stderr)
                    cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                    self.assertNotIn('"df"', cmds)
                    self.assertFalse(self.app_dir.exists())

        # 3. Multiple documents refused on BOTH parsers.
        multi_doc_cases = [
            ("two-mappings", "Theme: dark\n---\nWorkers: 2\n"),
            ("mapping-then-null", "---\nTheme: dark\n---\n"),
            ("end-then-second", "---\nTheme: dark\n...\n---\nWorkers: 2\n"),
        ]
        for mode_label, no_pyyaml in parser_modes:
            for label, content in multi_doc_cases:
                with self.subTest(mode=mode_label, multi_doc=label):
                    options_yml.write_text(content, encoding="utf-8")
                    (self.root / "commands.jsonl").unlink(missing_ok=True)
                    res = self.run_script(
                        "install",
                        TEST_VERSION="261007-65faaae5d",
                        AF_TEST_NO_PYYAML=no_pyyaml,
                        TEST_LOW_DISK="1",
                    )
                    self.assertNotEqual(res.returncode, 0, f"{mode_label} must refuse multi doc {label}")
                    self.assertIn("multiple YAML documents", res.stderr)
                    cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                    self.assertNotIn('"df"', cmds)

        # 4. Any '<<' merge key (including duplicate '<<' and nested '<<') refused on BOTH parsers;
        # non-string nested mapping key refused with "plain strings" on PyYAML.
        merge_cases = [
            ("duplicate-merge", "<<: {HttpHost: 0.0.0.0, Public: true, AuthMode: public}\n<<: {}\n"),
            ("single-merge", "<<: {Theme: dark}\n"),
            ("nested-merge", "Nested:\n  <<: {a: 1}\n"),
            ("seq-nested-merge", "TrustedProxies:\n  - <<: {a: 1}\n"),
            # Block forms reach the fallback's merge check (flow forms are refused earlier as flow).
            ("block-nested-merge", "Nested:\n  <<:\n    Foo: 1\n"),
            ("block-seq-nested-merge", "Nested:\n  - <<:\n      Foo: 1\n"),
            ("block-dseq-nested-merge", "Nested:\n  - - <<: x\n"),
        ]
        for mode_label, no_pyyaml in parser_modes:
            for label, content in merge_cases:
                with self.subTest(mode=mode_label, merge=label):
                    options_yml.write_text(content, encoding="utf-8")
                    (self.root / "commands.jsonl").unlink(missing_ok=True)
                    res = self.run_script(
                        "install",
                        TEST_VERSION="261007-65faaae5d",
                        AF_TEST_NO_PYYAML=no_pyyaml,
                        TEST_LOW_DISK="1",
                    )
                    self.assertNotEqual(res.returncode, 0, f"{mode_label} must refuse {label}")
                    cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                    self.assertNotIn('"df"', cmds)
                    if mode_label == "pyyaml" or label.startswith("block-"):
                        self.assertIn("merge keys", res.stderr)

        if any(m == "pyyaml" for m, _ in parser_modes):
            options_yml.write_text("Nested:\n  123: foo\n", encoding="utf-8")
            (self.root / "commands.jsonl").unlink(missing_ok=True)
            res_nonstr = self.run_script("install", TEST_VERSION="261007-65faaae5d", TEST_LOW_DISK="1")
            self.assertNotEqual(res_nonstr.returncode, 0)
            self.assertIn("plain strings", res_nonstr.stderr)
            self.assertNotIn('"df"', (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else "")

        # 5. Zero documents (empty, comment-only, single-BOM-only) and single-BOM benign mapping pass
        # BOTH parsers (advancing past options.yml validation to df under TEST_LOW_DISK=1).
        accepted_cases = [
            ("empty", ""),
            ("comment-only", "# just a comment\n\n"),
            ("single-bom-empty", "\ufeff"),
            ("single-bom-benign", "\ufeffTheme: grayscale\n"),
        ]
        for mode_label, no_pyyaml in parser_modes:
            for label, content in accepted_cases:
                with self.subTest(mode=mode_label, accepted=label):
                    options_yml.write_text(content, encoding="utf-8")
                    (self.root / "commands.jsonl").unlink(missing_ok=True)
                    res = self.run_script(
                        "install",
                        TEST_VERSION="261007-65faaae5d",
                        AF_TEST_NO_PYYAML=no_pyyaml,
                        TEST_LOW_DISK="1",
                    )
                    self.assertNotEqual(res.returncode, 0)
                    cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
                    self.assertTrue(
                        any(c[0] == "df" for c in cmds),
                        f"{mode_label} should accept {label} and reach df; stderr={res.stderr}",
                    )

    def test_r9_env_strict_subset_refusals_and_shared_parser(self):
        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)

        secret_val = "NeverEchoEnvSecretVal99"
        bad_env_cases = [
            ("chained-empty-dquote-squote", f'PHOTOPRISM_SITE_CAPTION="" \'{secret_val}\n'),
            ("leading-equals", f"=X='{secret_val}\n"),
            ("chained-dquote-squote", f'PHOTOPRISM_SITE_CAPTION="a{secret_val}"\'\n'),
            ("chained-dquote-space-dquote", f'PHOTOPRISM_SITE_CAPTION="a{secret_val}" "\n'),
            ("triple-dquote", f'PHOTOPRISM_SITE_CAPTION="""{secret_val}\n'),
            ("chained-squote-squote", f"PHOTOPRISM_SITE_CAPTION='a{secret_val}''\n"),
            ("nbsp-before-hash", f'\u00a0#X="{secret_val}\n'),
            ("nbsp-before-equals", f"KEY\u00a0={secret_val}\n"),
            ("equals-nbsp-path", f"PHOTOPRISM_STORAGE_PATH=\u00a0/srv/{secret_val}\n"),
            ("ideographic-space-key", f"PHOTOPRISM_STORAGE_PATH\u3000=/srv/{secret_val}\n"),
            ("auth-secret-chained-empty", 'PHOTOPRISM_AUTH_SECRET="" ""\n'),
            ("dquote-escaped-quote", f'PHOTOPRISM_SITE_CAPTION="My \\"{secret_val}\\" Photos"\n'),
            ("unquoted-double-backslash", f"PHOTOPRISM_SITE_DESCRIPTION={secret_val} \\\\\n"),
            ("dquote-backslash", f'PHOTOPRISM_SITE_CAPTION="{secret_val}\\n"\n'),
            ("unquoted-dollar", f"PHOTOPRISM_SITE_CAPTION=$HOME_{secret_val}\n"),
            ("dquote-dollar", f'PHOTOPRISM_SITE_CAPTION="$HOME_{secret_val}"\n'),
            ("unquoted-backtick", f"PHOTOPRISM_SITE_CAPTION=`{secret_val}`\n"),
            ("bare-cr", f"PHOTOPRISM_WORKERS=2\r{secret_val}\n"),
            ("control-x1f", f"PHOTOPRISM_STORAGE_PATH=\x1f{secret_val}\n"),
            ("utf8-bom", f"\ufeffPHOTOPRISM_WORKERS=2\n"),
            ("leading-space-key", f" PHOTOPRISM_WORKERS={secret_val}\n"),
            ("space-before-eq", f"PHOTOPRISM_WORKERS ={secret_val}\n"),
            ("space-after-eq", f"PHOTOPRISM_WORKERS= {secret_val}\n"),
            ("trailing-space-unquoted", f"PHOTOPRISM_WORKERS={secret_val} \n"),
            ("dup-managed-http-host", "PHOTOPRISM_HTTP_HOST=127.0.0.1\nPHOTOPRISM_HTTP_HOST=0.0.0.0\n"),
            ("dup-managed-storage", f"PHOTOPRISM_STORAGE_PATH={self.root / 'srv/a'}\nPHOTOPRISM_STORAGE_PATH=\n"),
            ("dup-managed-auth-secret", f"PHOTOPRISM_AUTH_SECRET={secret_val}a\nPHOTOPRISM_AUTH_SECRET={secret_val}b\n"),
        ]
        for label, content in bad_env_cases:
            with self.subTest(bad_env=label):
                self.env_file.write_text(content, encoding="utf-8")
                (self.root / "commands.jsonl").unlink(missing_ok=True)
                res = self.run_script("install", TEST_VERSION="261007-65faaae5d")
                self.assertNotEqual(res.returncode, 0, f"installer must refuse {label}")
                self.assertRegex(res.stderr, r"line \d+")
                self.assertNotIn(secret_val, res.stdout + res.stderr)
                cmds = (self.root / "commands.jsonl").read_text() if (self.root / "commands.jsonl").exists() else ""
                self.assertNotIn('"apt-get"', cmds)
                self.assertFalse(self.app_dir.exists())

        # Empty quoted PHOTOPRISM_AUTH_SECRET="" is valid in the strict subset, treated as unset by
        # the rewriter (which generates a fresh 64-char secret), and ';' comments are preserved.
        self.env_file.write_text(
            "; operator note\n"
            'PHOTOPRISM_AUTH_SECRET=""\n'
            'PHOTOPRISM_SITE_CAPTION="Family Album"\n'
            "PHOTOPRISM_SITE_AUTHOR='Jane Doe'\n"
            "PHOTOPRISM_WORKERS=3\n",
            encoding="utf-8",
        )
        res_ok = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        cfg = self.parse_env_file()
        self.assertEqual(len(cfg["PHOTOPRISM_AUTH_SECRET"]), 64)
        self.assertEqual(cfg["PHOTOPRISM_WORKERS"], "3")
        rewritten = self.env_file.read_text(encoding="utf-8")
        self.assertIn("; operator note", rewritten)
        self.assertIn('PHOTOPRISM_SITE_CAPTION="Family Album"', rewritten)
        self.assertIn("PHOTOPRISM_SITE_AUTHOR='Jane Doe'", rewritten)

    def test_r9_live_listener_verification_and_rollback(self):
        # 1. Wildcard bind on APP_PORT owned by photoprism fails and rolls back fresh install.
        for label, ss_line in [
            ("ipv4-wildcard", 'LISTEN 0 4096 0.0.0.0:8406 0.0.0.0:* users:(("photoprism",pid=4321,fd=7))'),
            ("star-wildcard", 'LISTEN 0 4096 *:8406 *:* users:(("photoprism",pid=4321,fd=7))'),
            ("ipv6-wildcard", 'LISTEN 0 4096 [::]:8406 [::]:* users:(("photoprism",pid=4321,fd=7))'),
            ("wrong-ip", 'LISTEN 0 4096 192.168.1.10:8406 0.0.0.0:* users:(("photoprism",pid=4321,fd=7))'),
        ]:
            with self.subTest(bad_listener=label):
                self._reset_install_state()
                res = self.run_script(
                    "install",
                    TEST_VERSION="261007-65faaae5d",
                    TEST_MIGRATE_NO_INIT_FILES="1",
                    TEST_SS_OUTPUT=ss_line,
                )
                self.assertNotEqual(res.returncode, 0, f"expected listener failure for {label}")
                self.assertIn("live listener", res.stderr.lower())
                self.assertFalse(self.app_dir.exists())
                self.assertFalse(self.lock_file.exists())

        # 2. PhotoPrism unexpectedly bound on default port 2342 when APP_PORT=8406 fails and rolls back an update.
        self._reset_install_state()
        res_v1 = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res_v1.returncode, 0, res_v1.stdout + res_v1.stderr)
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261007-65faaae5d")

        res_v2_bad2342 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="261029-963b58c50",
            TEST_SS_PORT_2342_OUTPUT='LISTEN 0 4096 0.0.0.0:2342 0.0.0.0:* users:(("photoprism",pid=4321,fd=8))',
        )
        self.assertNotEqual(res_v2_bad2342.returncode, 0)
        self.assertIn("2342", res_v2_bad2342.stderr)
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261007-65faaae5d")

        # 3. Unrelated process on 0.0.0.0:2342 is ignored while photoprism listens cleanly on 127.0.0.1:8406.
        res_v2_other2342 = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="261029-963b58c50",
            TEST_SS_PORT_2342_OUTPUT='LISTEN 0 4096 0.0.0.0:2342 0.0.0.0:* users:(("otherapp",pid=9999,fd=5))',
        )
        self.assertEqual(res_v2_other2342.returncode, 0, res_v2_other2342.stdout + res_v2_other2342.stderr)
        self.assertEqual((self.app_dir / ".af-version").read_text().strip(), "261029-963b58c50")

        # 3b. A foreign process that is also named "photoprism" (not MainPID, not in the unit's cgroup)
        # on 0.0.0.0:2342 is ignored too: ownership is MainPID/cgroup only.
        res_foreign_pp = self.run_script(
            "install",
            AF_PACKAGE_ACTION="reinstall",
            TEST_VERSION="261029-963b58c50",
            TEST_SS_PORT_2342_OUTPUT='LISTEN 0 4096 0.0.0.0:2342 0.0.0.0:* users:(("photoprism",pid=2147480000,fd=5))',
        )
        self.assertEqual(res_foreign_pp.returncode, 0, res_foreign_pp.stdout + res_foreign_pp.stderr)
        self.assertNotIn("live listener", res_foreign_pp.stderr.lower())

        # 4. When 'ss' is unavailable in PATH, installer warns and succeeds.
        no_ss_bin = self.root / "no-ss-bin"
        no_ss_bin.mkdir(parents=True, exist_ok=True)
        for src_dir in (self.root / "mock-bin", Path("/usr/local/bin"), Path("/usr/bin"), Path("/bin")):
            if not src_dir.is_dir():
                continue
            for entry in src_dir.iterdir():
                if entry.name == "ss":
                    continue
                dst = no_ss_bin / entry.name
                if not dst.exists() and not dst.is_symlink():
                    try:
                        dst.symlink_to(entry)
                    except OSError:
                        pass
        res_no_ss = self.run_script(
            "install",
            AF_PACKAGE_ACTION="reinstall",
            TEST_VERSION="261029-963b58c50",
            PATH=str(no_ss_bin),
        )
        self.assertEqual(res_no_ss.returncode, 0, res_no_ss.stdout + res_no_ss.stderr)
        self.assertIn("Skipping live listener verification", res_no_ss.stderr)

    def test_r9_remover_strict_env_parser(self):
        etc_dir = self.root / "etc/photoprism"
        etc_dir.mkdir(parents=True, exist_ok=True)
        etc_dir.chmod(0o750)
        ext_import = self.root / "srv/r9-ext-import"
        ext_import.mkdir(parents=True, exist_ok=True)
        secret_tok = "NeverLogRemoverStrictSecret88"

        self.env_file.write_text(
            f"; PHOTOPRISM_STORAGE_PATH={self.root / 'srv/semicolon-commented'}\n"
            f"PHOTOPRISM_STORAGE_PATH\u00a0={self.root / 'srv/nbsp-key-ignored'}\n"
            f'PHOTOPRISM_ORIGINALS_PATH="{self.root / "srv/chained-ignored"}"\' {secret_tok}\n'
            f"PHOTOPRISM_IMPORT_PATH={ext_import}\n",
            encoding="utf-8",
        )
        rem = self.run_script("remove", DELETE_DATA="true")
        self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
        self.assertIn(f"PHOTOPRISM_IMPORT_PATH={ext_import}", rem.stdout)
        self.assertNotIn("semicolon-commented", rem.stdout)
        self.assertNotIn("nbsp-key-ignored", rem.stdout)
        self.assertNotIn("chained-ignored", rem.stdout)
        self.assertNotIn(secret_tok, rem.stdout + rem.stderr)
        self.assertIn("Ignoring unsupported syntax", rem.stdout)
        self.assertIn("Could not fully determine external PhotoPrism paths", rem.stdout + rem.stderr)

    def test_r9_rollback_non_regular_created_dirs_and_preexisting_dir_files(self):
        # 1. Opus N3: when created-dirs.txt is replaced by a directory or a symlink, rollback must
        # NOT purge the newly created photoprism user and must NOT follow the symlink.
        for mode in ("dir", "symlink"):
            with self.subTest(corrupt_created_dirs=mode):
                self._reset_install_state()
                victim_dir = self.root / "srv/should-not-rmdir"
                victim_dir.mkdir(parents=True, exist_ok=True)
                sym_target = self.root / "srv/fake-created-dirs.txt"
                sym_target.write_text(f"{victim_dir}\n", encoding="utf-8")
                res = self.run_script(
                    "install",
                    TEST_VERSION="261007-65faaae5d",
                    TEST_FAILURE="readiness",
                    TEST_MIGRATE_NO_INIT_FILES="1",
                    TEST_MIGRATE_CORRUPT_CREATED_DIRS=mode,
                    TEST_MIGRATE_CORRUPT_TARGET=str(sym_target),
                )
                self.assertNotEqual(res.returncode, 0)
                cmds = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
                self.assertTrue(any(c[0] == "useradd" and c[-1] == "photoprism" for c in cmds))
                self.assertFalse(any(c[0] in ("userdel", "groupdel") for c in cmds), cmds)
                self.assertTrue((self.root / "users/photoprism").exists())
                self.assertTrue(victim_dir.is_dir(), "rollback must not follow symlinked created-dirs.txt")
                self.assertIn("Keeping the 'photoprism' system user", res.stderr)
                self.assertFalse(self.lock_file.exists())

        # 2. Opus N5 (Item 7): when the photoprism user did NOT exist before, /var/lib/photoprism/storage
        # and storage/cache ALREADY existed, migrate writes storage/serial and storage/cache/.ppignore
        # into those pre-existing directories, and readiness fails: rollback must keep the newly created
        # photoprism user so those files are NOT left owned by a purged UID.
        self._reset_install_state()
        (self.data_dir / "storage/cache").mkdir(parents=True, exist_ok=True)
        res_pre = self.run_script(
            "install",
            TEST_VERSION="261007-65faaae5d",
            TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res_pre.returncode, 0)
        cmds_pre = [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]
        self.assertTrue(any(c[0] == "useradd" and c[-1] == "photoprism" for c in cmds_pre))
        self.assertFalse(
            any(c[0] in ("userdel", "groupdel") for c in cmds_pre),
            f"must not purge newly created user while files remain in pre-existing dir: {cmds_pre}",
        )
        self.assertTrue((self.root / "users/photoprism").exists())
        self.assertTrue((self.data_dir / "storage/serial").is_file())
        self.assertTrue((self.data_dir / "storage/cache/.ppignore").is_file())
        self.assertIn("Keeping the 'photoprism' system user", res_pre.stderr)
        # Newly created empty sibling dirs and app/unit/env/DB are still cleaned up.
        for empty_sub in ("originals", "import", "storage/backup", "storage/users", "storage/sidecar"):
            self.assertFalse((self.data_dir / empty_sub).exists(), f"{empty_sub} should be removed")
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.env_file.exists())
        self.assertFalse(self.db_file.exists())
        self.assertFalse(self.lock_file.exists())

    def test_r9_app_tree_permissions_under_umask_077_and_after_rollback(self):
        # Real-VM finding: under common.sh's umask 077, tar --no-same-permissions can leave extracted
        # directories 0700 root:root (causing systemd 203/EXEC). Build tarballs with deliberately
        # restrictive 0700/0600 member modes and verify every directory on the path to the binary and
        # every runtime file PhotoPrism reads is traversable/readable (and stays so after rollback).
        self.build_release_tarball("261007-65faaae5d", "amd64", restrictive_modes=True)
        self.build_release_tarball("261029-963b58c50", "amd64", restrictive_modes=True)

        def assert_runtime_tree_modes(expected_version: str):
            self.assertEqual((self.app_dir / ".af-version").read_text().strip(), expected_version)
            for rel_dir in (".", "bin", "lib", "assets", "assets/static"):
                p = self.app_dir / rel_dir
                self.assertTrue(p.is_dir() and not p.is_symlink(), f"missing dir {p}")
                mode = p.stat().st_mode & 0o7777
                self.assertEqual(mode & 0o005, 0o005, f"dir {p} must be o+rx (got {oct(mode)})")
                self.assertEqual(mode & 0o022, 0, f"dir {p} must not be go+w (got {oct(mode)})")
                self.assertEqual(mode & 0o6000, 0, f"dir {p} must not be suid/sgid (got {oct(mode)})")

            bin_mode = (self.app_dir / "bin/photoprism").stat().st_mode & 0o7777
            self.assertEqual(bin_mode, 0o755, f"bin/photoprism must be 0755 (got {oct(bin_mode)})")

            for rel_file in (
                "lib/libtensorflow.so.2.18.0",
                "lib/libonnxruntime.so.1.20.0",
                "assets/static/index.html",
                ".af-defaults.yml",
            ):
                f = self.app_dir / rel_file
                self.assertTrue(f.is_file() and not f.is_symlink(), f"missing file {f}")
                fmode = f.stat().st_mode & 0o7777
                self.assertEqual(fmode & 0o004, 0o004, f"file {f} must be o+r (got {oct(fmode)})")
                self.assertEqual(fmode & 0o022, 0, f"file {f} must not be go+w (got {oct(fmode)})")
                self.assertEqual(fmode & 0o6000, 0, f"file {f} must not be suid/sgid (got {oct(fmode)})")

            for rel_data in (
                ".",
                "storage",
                "storage/cache",
                "storage/config",
                "storage/sidecar",
                "storage/albums",
                "storage/backup",
                "storage/users",
                "originals",
                "import",
            ):
                d = self.data_dir / rel_data
                self.assertTrue(d.is_dir(), f"missing data dir {d}")
                dmode = d.stat().st_mode & 0o777
                self.assertEqual(dmode, 0o750, f"data dir {d} must be 0750 (got {oct(dmode)})")

        res_fresh = self.run_script("install", TEST_VERSION="261007-65faaae5d")
        self.assertEqual(res_fresh.returncode, 0, res_fresh.stdout + res_fresh.stderr)
        assert_runtime_tree_modes("261007-65faaae5d")

        # Update to v2 fails readiness and rolls back to v1; restored tree must retain traversable/readable modes.
        res_rollback = self.run_script(
            "install",
            AF_PACKAGE_ACTION="update",
            TEST_VERSION="261029-963b58c50",
            TEST_FAILURE="readiness",
        )
        self.assertNotEqual(res_rollback.returncode, 0)
        assert_runtime_tree_modes("261007-65faaae5d")


class PhotoPrismCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "photoprism")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
