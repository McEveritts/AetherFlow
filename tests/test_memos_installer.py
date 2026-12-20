#!/usr/bin/env python3
"""Lifecycle and security regression tests for the native Memos marketplace package."""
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

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source


MOCK_HOST_CMD = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import posixpath
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import urllib.parse

DEFAULT_ROOT = '__TEST_ROOT__'
REAL_PYTHON3 = '__REAL_PYTHON3__'
REAL_CP = '__REAL_CP__'
root = Path(os.environ.get('TEST_ROOT') or DEFAULT_ROOT)
env_file = root / '.af-test-env.json'
snap = json.loads(env_file.read_text()) if env_file.exists() else {}


def cfg(key, default=''):
    return os.environ.get(key, snap.get(key, default))


command = Path(sys.argv[0]).name
args = sys.argv[1:]
failure = cfg('TEST_FAILURE', '')
version = cfg('TEST_VERSION', '26.11.3')
arch = cfg('TEST_ARCH', 'amd64')
memos_arch = {'amd64': 'linux_amd64', 'arm64': 'linux_arm64', 'armhf': 'linux_armv7'}.get(arch, 'linux_amd64')

if command == 'python3':
    os.execv(REAL_PYTHON3, [REAL_PYTHON3, *args])
if command == 'cp':
    fail_cp_match = cfg('TEST_FAIL_CP_MATCH', '')
    if fail_cp_match and any(fail_cp_match in a for a in args):
        sys.stderr.write(f'cp: simulated write error (ENOSPC) matching {fail_cp_match}\n')
        sys.exit(1)
    os.execv(REAL_CP, [REAL_CP, *args])

with (root / 'commands.jsonl').open('a') as log:
    log.write(json.dumps({'cmd': command, 'args': args}) + '\n')


def parse_memos_env():
    p = root / 'etc/memos/memos.env'
    vals = {}
    if not p.is_file():
        return vals
    for line in p.read_text().splitlines():
        s = line.strip()
        if not s or s.startswith('#'):
            continue
        # Match systemd EnvironmentFile behavior: do NOT strip shell 'export ' prefixes.
        m = re.match(r'^([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$', s)
        if not m:
            continue
        k, v = m.group(1), m.group(2).strip()
        if len(v) >= 2 and v[0] == v[-1] and v[0] in ('"', "'"):
            v = v[1:-1]
        vals[k] = v
    return vals


def resolve_memos_db_path():
    vals = parse_memos_env()
    data_dir = vals.get('MEMOS_DATA', str(root / 'var/lib/memos'))
    demo = vals.get('MEMOS_DEMO', '') in ('1', 't', 'T', 'true', 'TRUE', 'True')
    dsn = vals.get('MEMOS_DSN', '')
    if dsn:
        if dsn.startswith('file:'):
            parsed = urllib.parse.urlsplit(dsn)
            raw = urllib.parse.unquote(parsed.path)
            return Path(raw)
        return Path(dsn)
    return Path(posixpath.join(data_dir, 'memos_demo.db' if demo else 'memos_prod.db'))


def init_memos_db(db_path: Path):
    db_path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(db_path)
    try:
        conn.execute(
            'CREATE TABLE IF NOT EXISTS user ('
            'username TEXT PRIMARY KEY, display_name TEXT NOT NULL, '
            "password TEXT NOT NULL, role TEXT NOT NULL, "
            "row_status TEXT NOT NULL DEFAULT 'NORMAL')"
        )
        conn.execute(
            'CREATE TABLE IF NOT EXISTS instance_setting ('
            'name TEXT PRIMARY KEY, value TEXT NOT NULL)'
        )
        conn.execute(
            'CREATE TABLE IF NOT EXISTS refresh_token ('
            'token TEXT PRIMARY KEY, username TEXT NOT NULL)'
        )
        conn.commit()
    finally:
        conn.close()


owners_file = root / 'owners.json'


def load_owners():
    if owners_file.exists():
        try:
            return json.loads(owners_file.read_text())
        except Exception:
            return {}
    return {}


def save_owners(data):
    owners_file.write_text(json.dumps(data))


def owner_of(path_str: str):
    norm = os.path.normpath(path_str)
    owners = load_owners()
    rec = owners.get(norm)
    if isinstance(rec, list) and len(rec) == 2:
        return rec[0], rec[1]
    return 'root', 'root'


def uid_for_name(name: str) -> str:
    if name == 'root':
        return '0'
    if name == 'memos':
        return '999'
    if name.isdigit():
        return name
    return '1000'


def match_prefix_list(path_str: str, raw_list: str) -> bool:
    norm = os.path.normpath(path_str)
    for item in (p for p in raw_list.split(':') if p):
        inorm = os.path.normpath(item)
        if norm == inorm or norm.startswith(inorm.rstrip('/') + '/'):
            return True
    return False


if command == 'chown':
    recursive = False
    pos = []
    i = 0
    while i < len(args):
        a = args[i]
        if a == '--':
            pos.extend(args[i + 1:])
            break
        if a.startswith('-') and len(a) > 1:
            if 'R' in a:
                recursive = True
            i += 1
            continue
        pos.append(a)
        i += 1
    if len(pos) >= 2:
        spec = pos[0]
        if ':' in spec:
            own, grp = spec.split(':', 1)
            grp = grp or own
        else:
            own, grp = spec, ''
        owners = load_owners()
        for target_p in pos[1:]:
            norm = os.path.normpath(target_p)
            prev_own, prev_grp = owners.get(norm, ['root', 'root'])
            new_own = own or prev_own
            new_grp = grp or prev_grp
            owners[norm] = [new_own, new_grp]
            if recursive and os.path.isdir(norm) and not os.path.islink(norm):
                for dp, dns, fns in os.walk(norm):
                    owners[os.path.normpath(dp)] = [new_own, new_grp]
                    for fn in fns:
                        owners[os.path.normpath(os.path.join(dp, fn))] = [new_own, new_grp]
        save_owners(owners)
elif command == 'stat':
    is_fs = '-f' in args or '--file-system' in args
    fmt = None
    target_p = None
    i = 0
    while i < len(args):
        a = args[i]
        if a in ('-c', '--format') and i + 1 < len(args):
            fmt = args[i + 1]
            i += 2
        elif a.startswith('--format='):
            fmt = a.split('=', 1)[1]
            i += 1
        elif a.startswith('-c') and len(a) > 2:
            fmt = a[2:]
            i += 1
        elif a.startswith('-'):
            i += 1
        else:
            target_p = a
            i += 1
    if is_fs and fmt == '%T' and target_p:
        if match_prefix_list(target_p, cfg('TEST_TMPFS_PATHS', '')):
            print('tmpfs')
            sys.exit(0)
        os.execv('/usr/bin/stat', ['/usr/bin/stat', *args])
    elif not is_fs and fmt in ('%U', '%u', '%G', '%g', '%U:%G', '%u:%g') and target_p:
        if not os.path.lexists(target_p):
            sys.exit(1)
        own, grp = owner_of(target_p)
        if fmt == '%U':
            print(own)
        elif fmt == '%u':
            print(uid_for_name(own))
        elif fmt == '%G':
            print(grp)
        elif fmt == '%g':
            print(uid_for_name(grp))
        elif fmt == '%U:%G':
            print(f'{own}:{grp}')
        elif fmt == '%u:%g':
            print(f'{uid_for_name(own)}:{uid_for_name(grp)}')
        sys.exit(0)
    else:
        os.execv('/usr/bin/stat', ['/usr/bin/stat', *args])
elif command == 'findmnt':
    target_p = None
    i = 0
    while i < len(args):
        if args[i] in ('-T', '--target') and i + 1 < len(args):
            target_p = args[i + 1]
            i += 2
        else:
            i += 1
    if target_p and match_prefix_list(target_p, cfg('TEST_TMPFS_PATHS', '')):
        print('tmpfs')
    elif target_p and match_prefix_list(target_p, cfg('TEST_FINDMNT_RAMFS_PATHS', '')):
        print('ramfs')
    else:
        print('ext4')
    sys.exit(0)
elif command == 'mountpoint':
    target_p = next((a for a in reversed(args) if not a.startswith('-')), '')
    mps = {os.path.normpath(p) for p in cfg('TEST_MOUNTPOINTS', '').split(':') if p}
    is_mp = bool(target_p) and os.path.normpath(target_p) in mps
    if '-q' not in args:
        print(f'{target_p} is{" " if is_mp else " not "}a mountpoint')
    sys.exit(0 if is_mp else 1)
elif command in ('apt-get', 'useradd', 'usermod', 'userdel', 'groupdel', 'sleep'):
    if command == 'useradd':
        (root / 'users' / args[-1]).parent.mkdir(parents=True, exist_ok=True)
        (root / 'users' / args[-1]).touch()
    elif command == 'userdel':
        (root / 'users' / args[-1]).unlink(missing_ok=True)
elif command == 'runuser':
    # Enforce BUILDER_BRIEF lesson: runuser -u memos -- env -i ... and non-root reachability/ownership
    if '-u' not in args or '--' not in args:
        sys.stderr.write(f'runuser must use -u <user> -- ...: {args}\n')
        sys.exit(2)
    u_idx = args.index('-u')
    target_user = args[u_idx + 1] if u_idx + 1 < len(args) else ''
    if not (root / 'users' / target_user).exists():
        sys.stderr.write(f'runuser: user {target_user} does not exist\n')
        sys.exit(1)
    sep_idx = args.index('--')
    inner = args[sep_idx + 1:]
    if not inner or inner[0] != 'env' or '-i' not in inner[1:3]:
        sys.stderr.write(f'runuser must clear environment with env -i: {args}\n')
        sys.exit(2)
    # Strip env, -i, and KEY=VAL assignments
    j = 1
    while j < len(inner) and (inner[j].startswith('-') or '=' in inner[j]):
        j += 1
    cmd_args = inner[j:]
    if not cmd_args:
        sys.exit(2)

    scratch_root = os.environ.get('AF_JOB_SCRATCH_ROOT', '')
    unwritable = {os.path.normpath(p) for p in cfg('TEST_UNWRITABLE_PATHS', '').split(':') if p}
    unreadable = {os.path.normpath(p) for p in cfg('TEST_UNREADABLE_PATHS', '').split(':') if p}
    unexecutable = {os.path.normpath(p) for p in cfg('TEST_UNEXECUTABLE_PATHS', '').split(':') if p}
    root_norm = os.path.normpath(str(root))

    def has_perm(path_str, need_bit):
        # need_bit: 4=r, 2=w, 1=x
        st = os.stat(path_str)
        mode = stat.S_IMODE(st.st_mode)
        own, grp = owner_of(path_str)
        if own == target_user:
            return bool(mode & (need_bit << 6))
        if grp == target_user:
            return bool(mode & (need_bit << 3))
        return bool(mode & need_bit)

    def check_reachable(p_str):
        norm = os.path.normpath(p_str)
        # Never allow service user to reach root's private 0700 scratch directory
        if scratch_root and (norm == os.path.normpath(scratch_root) or norm.startswith(os.path.normpath(scratch_root).rstrip('/') + '/')):
            sys.stderr.write(f'runuser non-root user cannot reach scratch root: {p_str}\n')
            return False
        if '/af-memos-scratch-' in p_str or '/af-memos-dbcheck-' in p_str or '/memos-api-' in p_str:
            sys.stderr.write(f'runuser non-root user cannot reach private root tmpdir: {p_str}\n')
            return False
        # Verify every ancestor directory strictly between test root and target is traversable (+x) by target_user
        if norm.startswith(root_norm + '/'):
            anc = os.path.dirname(norm)
            while anc and anc != root_norm and anc.startswith(root_norm + '/'):
                if not os.path.isdir(anc) or not has_perm(anc, 1):
                    sys.stderr.write(f'runuser {target_user} cannot traverse ancestor {anc} for {p_str}\n')
                    return False
                anc = os.path.dirname(anc)
        return True

    if cmd_args[0] == 'test' and len(cmd_args) >= 3:
        flag, target_p = cmd_args[1], cmd_args[2]
        if not check_reachable(target_p):
            sys.exit(1)
        tp = Path(target_p)
        norm_t = os.path.normpath(target_p)
        if flag == '-f':
            sys.exit(0 if tp.is_file() else 1)
        if flag == '-w':
            if norm_t in unwritable or not tp.exists():
                sys.exit(1)
            sys.exit(0 if has_perm(norm_t, 2) else 1)
        if flag == '-r':
            if norm_t in unreadable or not tp.exists():
                sys.exit(1)
            sys.exit(0 if has_perm(norm_t, 4) else 1)
        if flag == '-x':
            if norm_t in unexecutable or not tp.exists():
                sys.exit(1)
            sys.exit(0 if has_perm(norm_t, 1) else 1)
        sys.exit(1)
    elif cmd_args[0] == 'cat':
        targets = [a for a in cmd_args[1:] if a != '--']
        if not targets:
            sys.exit(1)
        for t in targets:
            norm_t = os.path.normpath(t)
            if not check_reachable(t) or norm_t in unreadable:
                sys.exit(1)
            tp = Path(t)
            if not tp.is_file() or not has_perm(norm_t, 4):
                sys.exit(1)
            sys.stdout.buffer.write(tp.read_bytes())
        sys.exit(0)
    elif cmd_args[0] == 'python3':
        # Check reachability & readability for any file/dir path argument under test root
        for a in cmd_args[1:]:
            if a.startswith(root_norm + '/'):
                norm_a = os.path.normpath(a)
                if not check_reachable(norm_a) or norm_a in unreadable:
                    sys.exit(1)
                if os.path.exists(norm_a) and not has_perm(norm_a, 4):
                    sys.exit(1)
        res = subprocess.run([REAL_PYTHON3, *cmd_args[1:]], env={'PATH': '/usr/bin:/bin'})
        sys.exit(res.returncode)
    else:
        sys.stderr.write(f'Unsupported mocked runuser command: {cmd_args}\n')
        sys.exit(2)
elif command == 'id':
    user = args[-1] if args else ''
    if (root / 'users' / user).exists():
        print('999')
        sys.exit(0)
    sys.exit(1)
elif command == 'getent':
    if len(args) >= 2 and args[0] in ('passwd', 'group'):
        if (root / 'users' / args[1]).exists():
            print(f'{args[1]}:x:999:999::/var/lib/memos:/usr/sbin/nologin')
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
        if failure == 'stage_stop':
            sys.exit(1)
        if cfg('TEST_FAIL_STOP_ON_ROLLBACK', '') == '1' and (root / '.api-failed-once').exists():
            sys.exit(1)
        plant_spec = cfg('TEST_PLANT_SYMLINK_ON_STOP', '')
        if plant_spec and '=' in plant_spec and not (root / '.symlink-planted-on-stop').exists():
            (root / '.symlink-planted-on-stop').touch()
            link_p, target_p = plant_spec.split('=', 1)
            lp = Path(link_p)
            lp.parent.mkdir(parents=True, exist_ok=True)
            if lp.is_symlink() or lp.is_file():
                lp.unlink()
            elif lp.is_dir():
                shutil.rmtree(lp)
            lp.symlink_to(target_p, target_is_directory=True)
        active_file.unlink(missing_ok=True)
    elif sub in ('start', 'restart'):
        if sub == 'restart' and failure == 'restart':
            sys.exit(1)
        if unit_key == 'af-memos':
            env_vals = parse_memos_env()
            addr = env_vals.get('MEMOS_ADDR', '')
            # Reproduce upstream server.go fmt.Sprintf("%s:%d", Addr, Port): bare IPv6 fails
            if ':' in addr and not (addr.startswith('[') and addr.endswith(']')):
                sys.stderr.write(f'failed to listen: address {addr}:8402: too many colons in address\n')
                sys.exit(1)
            exec_start = ''
            unit_p = root / 'etc/systemd/system/af-memos.service'
            if unit_p.is_file():
                for uline in unit_p.read_text().splitlines():
                    if uline.startswith('ExecStart='):
                        exec_start = uline.split('=', 1)[1]
                        break
            with (root / 'memos-restarts.jsonl').open('a') as rf:
                rf.write(json.dumps({'sub': sub, 'addr': addr, 'port': env_vals.get('MEMOS_PORT', ''), 'exec_start': exec_start}) + '\n')
            restart_lines = [l for l in (root / 'memos-restarts.jsonl').read_text().splitlines() if l.strip()]
            if failure == 'needs_setup_after_final_restart' and len(restart_lines) >= 2:
                (root / '.needs-setup-after-restart').touch()
        active_file.touch()
        # Simulate Memos creating/migrating its SQLite DB on startup
        if unit_key == 'af-memos':
            db_path = resolve_memos_db_path()
            corrupt_marker = root / '.corrupted-once'
            if (
                failure == 'readiness'
                and db_path.exists()
                and cfg('TEST_CORRUPT_DB_ON_START', '') == '1'
                and not corrupt_marker.exists()
            ):
                corrupt_marker.touch()
                db_path.write_bytes(b'partially-migrated-db')
                Path(str(db_path) + '-wal').write_bytes(b'corrupted-wal')
                Path(str(db_path) + '-shm').write_bytes(b'corrupted-shm')
            elif not db_path.exists():
                init_memos_db(db_path)
                owners = load_owners()
                owners[os.path.normpath(str(db_path))] = ['memos', 'memos']
                save_owners(owners)
    elif sub == 'reset-failed':
        pass
elif command == 'curl':
    # Parse curl config files (-K / --config), method (-X), headers (-H), data (-d), output (-o), dump-header (-D)
    config_text = ''
    config_modes = []
    headers = []
    method = 'GET'
    data_payload = None
    data_file_modes = []
    target = None
    dump_header = None
    dump_header_mode = None
    write_out = ''
    fail_on_http = False

    i = 0
    while i < len(args):
        arg = args[i]
        if arg in ('-f', '--fail') or (arg.startswith('-') and not arg.startswith('--') and 'f' in arg[1:]):
            fail_on_http = True
        if arg in ('-K', '--config') and i + 1 < len(args):
            src = args[i + 1]
            if src == '-':
                config_text += sys.stdin.read() + '\n'
            else:
                p = Path(src)
                config_modes.append(stat.S_IMODE(p.stat().st_mode))
                config_text += p.read_text() + '\n'
            i += 2
        elif arg.startswith('--config='):
            src = arg.split('=', 1)[1]
            if src == '-':
                config_text += sys.stdin.read() + '\n'
            else:
                p = Path(src)
                config_modes.append(stat.S_IMODE(p.stat().st_mode))
                config_text += p.read_text() + '\n'
            i += 1
        elif arg in ('-X', '--request') and i + 1 < len(args):
            method = args[i + 1].upper()
            i += 2
        elif arg in ('-H', '--header') and i + 1 < len(args):
            headers.append(args[i + 1])
            i += 2
        elif arg in ('-d', '--data', '--data-raw', '--data-binary') and i + 1 < len(args):
            val = args[i + 1]
            if val.startswith('@'):
                src = val[1:]
                if src == '-':
                    data_payload = sys.stdin.read()
                else:
                    p = Path(src)
                    data_file_modes.append(stat.S_IMODE(p.stat().st_mode))
                    data_payload = p.read_text()
            else:
                data_payload = val
            if method == 'GET':
                method = 'POST'
            i += 2
        elif arg in ('-o', '--output') and i + 1 < len(args):
            target = args[i + 1]
            i += 2
        elif arg in ('-D', '--dump-header') and i + 1 < len(args):
            dump_header = args[i + 1]
            dp = Path(dump_header)
            if dp.exists():
                dump_header_mode = stat.S_IMODE(dp.stat().st_mode)
            i += 2
        elif arg == '-w' and i + 1 < len(args):
            write_out = args[i + 1]
            i += 2
        else:
            i += 1

    # Extract header lines from -K config
    for line in config_text.splitlines():
        m = line.strip()
        if m.startswith('header'):
            _, _, rhs = m.partition('=')
            headers.append(rhs.strip().strip('"'))

    url = next((a for a in args if a.startswith('http://') or a.startswith('https://')), '')

    def emit(body_text):
        if target and target != '/dev/null':
            Path(target).parent.mkdir(parents=True, exist_ok=True)
            Path(target).write_text(body_text)
        elif target != '/dev/null':
            sys.stdout.write(body_text)

    # Loopback Memos healthz + REST API endpoints
    if '127.0.0.1' in url or '[::1]' in url:
        lock_existed = (root / 'install/.memos.lock').exists()
        path_only = url.split('://', 1)[1].split('/', 1)[1] if '/' in url.split('://', 1)[1] else ''
        path_only = '/' + path_only.split('?', 1)[0]

        if path_only == '/healthz':
            with (root / 'readiness-probes.jsonl').open('a') as f:
                f.write(json.dumps({'url': url, 'lock_existed': lock_existed}) + '\n')
            if failure == 'readiness':
                sys.exit(22)
            if not (root / 'systemd-state/af-memos.active').exists():
                sys.exit(7)
            if write_out == '%{http_code}':
                print('200')
            else:
                emit('Service ready.')
            sys.exit(0)

        # Record Memos API call metadata (without secrets)
        auth_header = next((h for h in headers if h.lower().startswith('authorization:')), '')
        cookie_header = next((h for h in headers if h.lower().startswith('grpc-metadata-cookie:')), '')
        with (root / 'memos-api-calls.jsonl').open('a') as f:
            f.write(json.dumps({
                'method': method,
                'path': path_only,
                'url': url,
                'lock_existed': lock_existed,
                'has_auth_header': bool(auth_header),
                'has_refresh_cookie': 'memos_refresh=' in cookie_header,
                'config_modes': config_modes,
                'data_file_modes': data_file_modes,
                'dump_header_mode': dump_header_mode,
                'active_addr': parse_memos_env().get('MEMOS_ADDR', ''),
            }) + '\n')

        if not (root / 'systemd-state/af-memos.active').exists():
            sys.exit(7)

        db_path = resolve_memos_db_path()
        init_memos_db(db_path)

        if path_only == '/api/instance/profile' and method == 'GET':
            if failure == 'profile':
                sys.exit(22)
            if failure == 'missing_needs_setup':
                emit(json.dumps({'version': version}))
                sys.exit(0)
            if failure == 'non_bool_needs_setup':
                emit(json.dumps({'version': version, 'needsSetup': 'true'}))
                sys.exit(0)
            conn = sqlite3.connect(db_path)
            user_count = conn.execute('SELECT COUNT(*) FROM user').fetchone()[0]
            conn.close()
            needs_setup = (user_count == 0)
            if failure == 'already_setup':
                needs_setup = False
            if (root / '.needs-setup-after-restart').exists():
                needs_setup = True
            emit(json.dumps({'version': version, 'needsSetup': needs_setup}))
            sys.exit(0)

        if path_only == '/api/users' and method == 'POST':
            if failure == 'seed_user':
                sys.exit(22)
            body = json.loads(data_payload or '{}')
            username = body.get('username', '')
            password = body.get('password', '')
            display_name = body.get('displayName', username)
            if not username or not password:
                sys.exit(22)
            conn = sqlite3.connect(db_path)
            count = conn.execute('SELECT COUNT(*) FROM user').fetchone()[0]
            role = 'ADMIN' if count == 0 else 'USER'
            cols = {r[1] for r in conn.execute('PRAGMA table_info(user)').fetchall()}
            if 'row_status' in cols:
                conn.execute(
                    "INSERT INTO user(username, display_name, password, role, row_status) VALUES (?, ?, ?, ?, 'NORMAL')",
                    (username, display_name, password, role),
                )
            else:
                conn.execute(
                    'INSERT INTO user(username, display_name, password, role) VALUES (?, ?, ?, ?)',
                    (username, display_name, password, role),
                )
            conn.commit()
            conn.close()
            resp = {'name': f'users/{username}', 'username': username, 'displayName': display_name, 'role': role, 'state': 'NORMAL'}
            if failure == 'bad_create_role':
                resp['role'] = 'USER'
            elif failure == 'missing_create_role':
                resp.pop('role', None)
            elif failure == 'bad_create_username':
                resp['username'] = 'someone-else'
            emit(json.dumps(resp))
            sys.exit(0)

        if path_only.startswith('/api/users/') and method == 'GET':
            if failure == 'get_user_transport':
                if write_out == '%{http_code}':
                    print('000')
                sys.exit(7)
            if failure == 'get_user_500':
                if fail_on_http:
                    sys.exit(22)
                if write_out == '%{http_code}':
                    print('500')
                sys.exit(0)
            if failure == 'get_user_404':
                if fail_on_http:
                    sys.exit(22)
                if write_out == '%{http_code}':
                    print('404')
                sys.exit(0)
            if failure == 'get_user_429':
                if fail_on_http:
                    sys.exit(22)
                if write_out == '%{http_code}':
                    print('429')
                sys.exit(0)
            if failure == 'get_user_408':
                if fail_on_http:
                    sys.exit(22)
                if write_out == '%{http_code}':
                    print('408')
                sys.exit(0)
            if not auth_header.startswith('Authorization: Bearer mock-jwt-token-for-'):
                if fail_on_http:
                    sys.exit(22)
                if write_out == '%{http_code}':
                    print('401')
                sys.exit(0)
            req_user = urllib.parse.unquote(path_only[len('/api/users/'):])
            conn = sqlite3.connect(db_path)
            cols = {r[1] for r in conn.execute('PRAGMA table_info(user)').fetchall()}
            if 'row_status' in cols:
                row = conn.execute(
                    'SELECT username, display_name, role, row_status FROM user WHERE username=?',
                    (req_user,),
                ).fetchone()
            else:
                r0 = conn.execute(
                    'SELECT username, display_name, role FROM user WHERE username=?',
                    (req_user,),
                ).fetchone()
                row = (*r0, 'NORMAL') if r0 else None
            conn.close()
            if not row:
                if fail_on_http:
                    sys.exit(22)
                if write_out == '%{http_code}':
                    print('404')
                sys.exit(0)
            u, dn, r, st = row
            override_st = cfg('TEST_GET_USER_STATE', '__UNSET__')
            if override_st != '__UNSET__':
                st = override_st
            emit(json.dumps({'name': f'users/{u}', 'username': u, 'displayName': dn, 'role': r, 'state': st}))
            if write_out == '%{http_code}':
                print('200')
            sys.exit(0)

        if path_only == '/api/users' and method == 'GET':
            if failure == 'list_users_fail':
                (root / '.api-failed-once').touch()
                sys.exit(22)
            if not auth_header.startswith('Authorization: Bearer mock-jwt-token-for-'):
                sys.exit(22)
            conn = sqlite3.connect(db_path)
            cols = {r[1] for r in conn.execute('PRAGMA table_info(user)').fetchall()}
            if 'row_status' in cols:
                rows = conn.execute('SELECT username, display_name, role, row_status FROM user').fetchall()
            else:
                rows = [(*r0, 'NORMAL') for r0 in conn.execute('SELECT username, display_name, role FROM user').fetchall()]
            conn.close()
            users = [{'name': f'users/{u}', 'username': u, 'displayName': dn, 'role': r, 'state': st} for u, dn, r, st in rows]
            if failure == 'extra_user':
                users.append({'name': 'users/evil-racer', 'username': 'evil-racer', 'displayName': 'evil-racer', 'role': 'USER', 'state': 'NORMAL'})
            next_token = 'page-2-token' if failure == 'list_users_paginated' else ''
            emit(json.dumps({'users': users, 'nextPageToken': next_token}))
            sys.exit(0)

        if path_only == '/api/auth/signin' and method == 'POST':
            if failure == 'signin':
                sys.exit(22)
            body = json.loads(data_payload or '{}')
            creds = body.get('passwordCredentials') or {}
            username = creds.get('username', '')
            password = creds.get('password', '')
            conn = sqlite3.connect(db_path)
            cols = {r[1] for r in conn.execute('PRAGMA table_info(user)').fetchall()}
            if 'row_status' in cols:
                row = conn.execute('SELECT password, role, row_status FROM user WHERE username=?', (username,)).fetchone()
            else:
                r0 = conn.execute('SELECT password, role FROM user WHERE username=?', (username,)).fetchone()
                row = (*r0, 'NORMAL') if r0 else None
            if not row or row[0] != password or str(row[2]).upper() != 'NORMAL':
                conn.close()
                sys.exit(22)
            refresh_tok = f'mock-refresh-token-for-{username}'
            conn.execute('INSERT OR REPLACE INTO refresh_token(token, username) VALUES (?, ?)', (refresh_tok, username))
            conn.commit()
            conn.close()
            if dump_header:
                Path(dump_header).write_text(
                    'HTTP/1.1 200 OK\r\n'
                    'Content-Type: application/json\r\n'
                    f'Grpc-Metadata-Set-Cookie: memos_refresh={refresh_tok}; Path=/; HttpOnly; SameSite=Lax\r\n'
                    '\r\n'
                )
            token = f'mock-jwt-token-for-{username}'
            emit(json.dumps({
                'user': {'name': f'users/{username}', 'username': username, 'role': row[1], 'state': row[2]},
                'accessToken': token,
            }))
            sys.exit(0)

        if path_only == '/api/instance/settings/GENERAL' and method == 'GET':
            conn = sqlite3.connect(db_path)
            row = conn.execute("SELECT value FROM instance_setting WHERE name='GENERAL'").fetchone()
            conn.close()
            gen = json.loads(row[0]) if row else {'disallowUserRegistration': False, 'customProfile': {'title': 'Memos'}}
            emit(json.dumps({'name': 'instance/settings/GENERAL', 'generalSetting': gen}))
            sys.exit(0)

        if path_only == '/api/instance/settings/GENERAL' and method == 'PATCH':
            if failure == 'disable_signup':
                (root / '.api-failed-once').touch()
                sys.exit(22)
            if not auth_header.startswith('Authorization: Bearer mock-jwt-token-for-'):
                sys.exit(22)
            body = json.loads(data_payload or '{}')
            gen = body.get('generalSetting') or {}
            if failure == 'disable_signup_unconfirmed':
                (root / '.api-failed-once').touch()
                gen = dict(gen)
                gen['disallowUserRegistration'] = False
            conn = sqlite3.connect(db_path)
            conn.execute(
                "INSERT OR REPLACE INTO instance_setting(name, value) VALUES ('GENERAL', ?)",
                (json.dumps(gen),),
            )
            conn.commit()
            conn.close()
            emit(json.dumps({'name': 'instance/settings/GENERAL', 'generalSetting': gen}))
            sys.exit(0)

        if path_only == '/api/auth/signout' and method == 'POST':
            if cookie_header and 'memos_refresh=' in cookie_header:
                _, _, rhs = cookie_header.partition('memos_refresh=')
                tok = rhs.split(';', 1)[0].strip()
                conn = sqlite3.connect(db_path)
                conn.execute('DELETE FROM refresh_token WHERE token=?', (tok,))
                conn.commit()
                conn.close()
            emit('{}')
            sys.exit(0)

        sys.exit(22)

    def build_mock_release_payload(spec):
        tag = spec['tag_name']
        clean_ver = tag[1:] if tag.startswith(('v', 'V')) else tag
        asset_name = f'memos_{clean_ver}_{memos_arch}.tar.gz'
        archive_path = root / f'releases/{asset_name}'
        if not archive_path.is_file():
            archive_path = root / 'releases/release.tar.gz'
        dmode = spec.get('digest_mode', cfg('TEST_DIGEST_MODE', 'release_json'))
        digest = hashlib.sha256(archive_path.read_bytes()).hexdigest() if archive_path.is_file() else ('0' * 64)
        custom_url = spec.get('custom_asset_url', cfg('TEST_CUSTOM_ASSET_URL', ''))
        dl_url = custom_url or f'https://github.com/usememos/memos/releases/download/{tag}/{asset_name}'
        assets = []
        if not spec.get('missing_asset'):
            asset = {
                'name': asset_name,
                'browser_download_url': dl_url,
            }
            if dmode == 'release_json':
                asset['digest'] = 'sha256:' + digest
            elif dmode == 'bad_release_json':
                asset['digest'] = 'sha256:' + ('0' * 64)
            assets.append(asset)
        if dmode in ('checksums_txt', 'bad_checksums_txt'):
            assets.append({
                'name': 'checksums.txt',
                'browser_download_url': f'https://github.com/usememos/memos/releases/download/{tag}/checksums.txt',
            })
        payload = {
            'tag_name': tag,
            'draft': bool(spec.get('draft', False)),
            'prerelease': bool(spec.get('prerelease', False)),
            'published_at': spec.get('published_at', '2026-12-20T00:00:00Z'),
            'author': None,
            'assets': assets,
        }
        pad_kb = int(spec.get('padding_kb', cfg('TEST_RELEASE_JSON_PADDING_KB', '0')) or '0')
        if pad_kb > 0:
            payload['body'] = 'A' * (pad_kb * 1024)
        return payload

    releases_list_file = cfg('TEST_RELEASES_JSON_FILE', '')
    mock_releases = None
    if releases_list_file and Path(releases_list_file).is_file():
        mock_releases = json.loads(Path(releases_list_file).read_text())

    # github_latest_tag redirect probe
    if url == 'https://github.com/usememos/memos/releases/latest' and '%{url_effective}' in write_out:
        if mock_releases is not None:
            stable = next((r for r in mock_releases if not r.get('draft') and not r.get('prerelease')), None)
            if not stable:
                sys.exit(22)
            print(f"https://github.com/usememos/memos/releases/tag/{stable['tag_name']}")
            sys.exit(0)
        tag_prefix = cfg('TEST_TAG_PREFIX', '')
        print(f'https://github.com/usememos/memos/releases/tag/{tag_prefix}{version}')
        sys.exit(0)

    # GitHub Releases List API (used by af_github_latest_release_json on nightly channel)
    if url.startswith('https://api.github.com/repos/usememos/memos/releases?'):
        q = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)
        page_num = int((q.get('page') or ['1'])[0])
        if page_num > 1:
            print('[]')
            sys.exit(0)
        if mock_releases is not None:
            print(json.dumps([build_mock_release_payload(r) for r in mock_releases]))
            sys.exit(0)
        tag_prefix = cfg('TEST_TAG_PREFIX', '')
        print(json.dumps([build_mock_release_payload({'tag_name': f'{tag_prefix}{version}'})]))
        sys.exit(0)

    # GitHub Releases API (latest / tags)
    if url.startswith('https://api.github.com/repos/usememos/memos/releases/'):
        if mock_releases is not None:
            if '/releases/tags/' in url:
                req_tag = url.rsplit('/releases/tags/', 1)[1].split('?', 1)[0]
                match = next((r for r in mock_releases if r.get('tag_name') == req_tag), None)
                if not match:
                    sys.exit(22)
                print(json.dumps(build_mock_release_payload(match)))
                sys.exit(0)
            stable = next((r for r in mock_releases if not r.get('draft') and not r.get('prerelease')), None)
            if not stable:
                sys.exit(22)
            print(json.dumps(build_mock_release_payload(stable)))
            sys.exit(0)
        tag_prefix = cfg('TEST_TAG_PREFIX', '')
        expected_tag = f'{tag_prefix}{version}'
        if '/releases/tags/' in url:
            req_tag = url.rsplit('/releases/tags/', 1)[1].split('?', 1)[0]
            if req_tag != expected_tag:
                sys.exit(22)
        print(json.dumps(build_mock_release_payload({'tag_name': expected_tag})))
        sys.exit(0)

    # Download targets
    if target and target != '/dev/null':
        bare = url.split('?', 1)[0]
        fname = bare.rsplit('/', 1)[-1]
        digest_mode = cfg('TEST_DIGEST_MODE', 'release_json')
        if fname == 'checksums.txt':
            if digest_mode in ('missing_digest',):
                sys.exit(22)
            tag_ver = url.split('/releases/download/', 1)[1].split('/', 1)[0].lstrip('vV')
            asset_name = f'memos_{tag_ver}_{memos_arch}.tar.gz'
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


MOCK_MEMOS_BIN = r'''#!/usr/bin/python3
import sys

VERSION = '__BIN_VERSION__'
args = sys.argv[1:]
if args in (['--version'], ['-V'], ['version']):
    print(VERSION)
    sys.exit(0)
sys.exit(0)
'''


_COMMON_HELPERS_RAW = None


def _get_common_helpers_raw():
    global _COMMON_HELPERS_RAW
    if _COMMON_HELPERS_RAW is None:
        source = read_common_sh_source()
        names = re.findall(r'(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$', source)
        _COMMON_HELPERS_RAW = common_functions(*(n for n in names if n != 'seed_jellyfin_master_user'))
    return _COMMON_HELPERS_RAW


class MemosFixture:
    """Isolated temp-root fixture using real AetherFlow common.sh helpers and mocked host binaries."""

    def __init__(self):
        self.temp = tempfile.TemporaryDirectory(prefix='af-memos-test-', dir='/var/tmp')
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
            .replace('__REAL_CP__', shutil.which('cp', path='/usr/bin:/bin') or '/bin/cp')
            .replace('__TESTS_DIR__', str(ROOT / 'tests'))
        )
        for name in (
            'apt-get', 'chown', 'cp', 'stat', 'findmnt', 'mountpoint', 'useradd', 'usermod', 'userdel', 'groupdel',
            'id', 'getent', 'dpkg', 'install', 'systemctl', 'curl', 'runuser',
        ):
            p = self.root / 'mock-bin' / name
            p.write_text(rendered_host)
            p.chmod(0o755)
        (self.root / 'mock-bin/python3').symlink_to(sys.executable)
        sleep_mock = self.root / 'mock-bin/sleep'
        sleep_mock.write_text('#!/bin/sh\nexit 0\n')
        sleep_mock.chmod(0o755)
        real_rm = shutil.which('rm', path='/usr/bin:/bin') or '/bin/rm'
        rm_mock = self.root / 'mock-bin/rm'
        rm_mock.write_text(
            '#!/bin/sh\n'
            'if [ -n "${TEST_FAIL_RM_ONEFS_TARGETS:-}" ]; then\n'
            '    _onefs=0\n'
            '    for _a in "$@"; do\n'
            '        [ "$_a" = "--one-file-system" ] && _onefs=1\n'
            '    done\n'
            '    if [ "$_onefs" -eq 1 ]; then\n'
            '        for _a in "$@"; do\n'
            '            case ":${TEST_FAIL_RM_ONEFS_TARGETS}:" in\n'
            '                *":${_a}:"*)\n'
            '                    echo "rm: cannot remove \'${_a}\': Device or resource busy" >&2\n'
            '                    exit 1\n'
            '                    ;;\n'
            '            esac\n'
            '        done\n'
            '    fi\n'
            'fi\n'
            f'exec {real_rm} "$@"\n'
        )
        rm_mock.chmod(0o755)

        helpers = self.rewrite(_get_common_helpers_raw())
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

        self.build_release('26.11.3', arch='linux_amd64', wrapped=False)
        self.build_release('26.11.2', arch='linux_amd64', wrapped=False)

    def close(self):
        self.temp.cleanup()

    def rewrite(self, text):
        prefixes = ('/usr/local', '/usr/bin', '/usr/sbin', '/usr/share', '/usr/lib',
                    '/opt', '/var', '/etc', '/srv', '/mnt', '/install', '/tmp', '/run', '/home', '/root', '/data')
        pattern = re.compile(r'(?<![\w/.-])(' + '|'.join(re.escape(p) for p in prefixes) + r')(?=/|[^\w.-]|$)')
        return pattern.sub(lambda m: str(self.root) + m.group(0), text)

    def build_release(self, version, arch='linux_amd64', wrapped=False):
        asset_name = f'memos_{version}_{arch}.tar.gz'
        bin_src = MOCK_MEMOS_BIN.replace('__BIN_VERSION__', version).encode('utf-8')
        prefix = f'memos_{version}_{arch}/' if wrapped else ''
        tar_path = self.root / 'releases' / asset_name
        with tarfile.open(tar_path, 'w:gz') as tf:
            ti = tarfile.TarInfo(prefix + 'memos')
            ti.size = len(bin_src)
            ti.mode = 0o755
            tf.addfile(ti, io.BytesIO(bin_src))
        return tar_path

    def run(self, action='install', **env_overrides):
        if action in ('remove', 'uninstall'):
            src = (ROOT / 'packages/package/remove/removepackage-memos').read_text()
            script_path = self.root / 'packages/package/remove/removepackage-memos'
        else:
            src = (ROOT / 'packages/package/install/installpackage-memos').read_text()
            script_path = self.root / 'packages/package/install/installpackage-memos'
        script_path.parent.mkdir(parents=True, exist_ok=True)
        script_path.write_text(self.rewrite(src))
        script_path.chmod(0o755)

        env = {
            **os.environ,
            'PATH': f"{self.root / 'mock-bin'}:/usr/bin:/bin",
            'TEST_ROOT': str(self.root),
            'TEST_VERSION': '26.11.3',
            'TEST_TAG_PREFIX': '',
            'TEST_BASE_DOMAIN': 'example.test',
            'TEST_DIGEST_MODE': 'release_json',
            'TEST_FAILURE': '',
            'TEST_CORRUPT_DB_ON_START': '0',
            'TEST_FAIL_STOP_ON_ROLLBACK': '0',
            'TEST_RELEASE_JSON_PADDING_KB': '0',
            'TEST_CUSTOM_ASSET_URL': '',
            'TEST_UNWRITABLE_PATHS': '',
            'TEST_UNREADABLE_PATHS': '',
            'TEST_UNEXECUTABLE_PATHS': '',
            'TEST_PLANT_SYMLINK_ON_STOP': '',
            'TEST_TMPFS_PATHS': '',
            'TEST_FINDMNT_RAMFS_PATHS': '',
            'TEST_MOUNTPOINTS': '',
            'TEST_FAIL_CP_MATCH': '',
            'TEST_FAIL_RM_ONEFS_TARGETS': '',
            'TEST_GET_USER_STATE': '__UNSET__',
            'TEST_RELEASES_JSON_FILE': '',
            'MASTER_USER': 'admin',
            'MASTER_PASS': 'initial-memos-secret-123',
            'AF_PACKAGE_ACTION': action,
            'AF_KEEP_EXISTING_SECRETS': '1' if action in ('update', 'reinstall') else '0',
            'AF_FORCE_PASSWORD_ROTATION': '0',
            'AF_CONFIG_PASS': '',
            'AF_CONFIG_USER': '',
            'AF_APP_PORT': '8402',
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
            timeout=120,
        )

    def memos_users(self, db_path=None):
        db = db_path or (self.root / 'var/lib/memos/memos_prod.db')
        conn = sqlite3.connect(db)
        try:
            return {r[0]: (r[1], r[2]) for r in conn.execute('SELECT username, password, role FROM user').fetchall()}
        finally:
            conn.close()

    def memos_refresh_tokens(self, db_path=None):
        db = db_path or (self.root / 'var/lib/memos/memos_prod.db')
        conn = sqlite3.connect(db)
        try:
            return conn.execute('SELECT token, username FROM refresh_token').fetchall()
        finally:
            conn.close()

    def memos_general_setting(self, db_path=None):
        db = db_path or (self.root / 'var/lib/memos/memos_prod.db')
        conn = sqlite3.connect(db)
        try:
            row = conn.execute("SELECT value FROM instance_setting WHERE name='GENERAL'").fetchone()
            return json.loads(row[0]) if row else {}
        finally:
            conn.close()

    def api_calls(self):
        p = self.root / 'memos-api-calls.jsonl'
        if not p.exists():
            return []
        return [json.loads(l) for l in p.read_text().splitlines() if l.strip()]

    def restarts(self):
        p = self.root / 'memos-restarts.jsonl'
        if not p.exists():
            return []
        return [json.loads(l) for l in p.read_text().splitlines() if l.strip()]

    def set_owner(self, path, owner, group=None):
        owners_p = self.root / 'owners.json'
        data = json.loads(owners_p.read_text()) if owners_p.exists() else {}
        data[os.path.normpath(str(path))] = [owner, group or owner]
        owners_p.write_text(json.dumps(data))

    def owners(self):
        owners_p = self.root / 'owners.json'
        return json.loads(owners_p.read_text()) if owners_p.exists() else {}

    def commands(self):
        p = self.root / 'commands.jsonl'
        if not p.exists():
            return []
        return [json.loads(l) for l in p.read_text().splitlines() if l.strip()]


@unittest.skipUnless(os.name == 'posix' and shutil.which('bash'), 'Requires Linux Bash')
class MemosInstallerTests(unittest.TestCase):
    def setUp(self):
        self.fx = MemosFixture()
        self.addCleanup(self.fx.close)

    def test_fresh_install_seeds_host_disables_registration_revokes_refresh_and_locks_after_readiness(self):
        res = self.fx.run('install', AF_APP_PORT='8409')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones 0..100
        self.assertIn('[PROGRESS:10]', res.stdout)
        self.assertIn('[PROGRESS:100]', res.stdout)

        # Binary, version receipt, safe CLI symlink
        binary = self.fx.root / 'opt/memos/memos'
        self.assertTrue(binary.is_file())
        self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.3')
        symlink = self.fx.root / 'usr/local/bin/memos'
        self.assertTrue(symlink.is_symlink())
        self.assertEqual(os.readlink(symlink), str(binary))

        # Environment config file & mode 0640
        env_cfg = self.fx.root / 'etc/memos/memos.env'
        self.assertTrue(env_cfg.is_file())
        self.assertEqual(env_cfg.stat().st_mode & 0o777, 0o640)

        # Ownership & modes on created dirs/files (Item 7)
        owners = self.fx.owners()
        self.assertEqual(owners.get(str(self.fx.root / 'var/lib/memos')), ['memos', 'memos'])
        self.assertEqual((self.fx.root / 'var/lib/memos').stat().st_mode & 0o777, 0o750)
        self.assertEqual(owners.get(str(self.fx.root / 'etc/memos')), ['root', 'memos'])
        self.assertEqual((self.fx.root / 'etc/memos').stat().st_mode & 0o777, 0o750)
        self.assertEqual(owners.get(str(env_cfg)), ['root', 'memos'])
        self.assertEqual(owners.get(str(self.fx.root / 'opt/memos')), ['root', 'root'])
        chown_cmds = [c['args'] for c in self.fx.commands() if c['cmd'] == 'chown']
        self.assertIn(['-h', 'memos:memos', '--', str(self.fx.root / 'var/lib/memos')], chown_cmds)
        self.assertIn(['-h', 'root:memos', '--', str(self.fx.root / 'etc/memos')], chown_cmds)
        env_text = env_cfg.read_text()
        self.assertIn('MEMOS_ADDR=127.0.0.1', env_text)
        self.assertIn('MEMOS_PORT=8409', env_text)
        self.assertIn(f'MEMOS_DATA={self.fx.root}/var/lib/memos', env_text)
        self.assertIn('MEMOS_DRIVER=sqlite', env_text)
        self.assertIn('MEMOS_INSTANCE_URL=https://memos.example.test', env_text)
        self.assertNotIn('0.0.0.0', env_text)

        # Hardened systemd unit
        unit = self.fx.root / 'etc/systemd/system/af-memos.service'
        unit_text = unit.read_text()
        self.assertIn('User=memos', unit_text)
        self.assertIn('Group=memos', unit_text)
        self.assertIn(f'EnvironmentFile={self.fx.root}/etc/memos/memos.env', unit_text)
        self.assertIn(f'ExecStart={self.fx.root}/opt/memos/memos --addr=127.0.0.1 --port=8409', unit_text)
        self.assertNotIn('--mode', unit_text)
        self.assertIn('UMask=0077', unit_text)
        self.assertIn('NoNewPrivileges=yes', unit_text)
        self.assertIn('ProtectSystem=strict', unit_text)
        self.assertIn('ProtectHome=true', unit_text)
        self.assertIn('PrivateTmp=yes', unit_text)
        self.assertIn(f'ReadWritePaths={self.fx.root}/var/lib/memos', unit_text)

        # Host account seeded, public registration disabled, sole user verified, refresh token revoked
        self.assertEqual(self.fx.memos_users(), {'admin': ('initial-memos-secret-123', 'ADMIN')})
        self.assertIs(self.fx.memos_general_setting().get('disallowUserRegistration'), True)
        self.assertEqual(self.fx.memos_refresh_tokens(), [])

        calls = self.fx.api_calls()
        call_pairs = [(c['method'], c['path']) for c in calls]
        self.assertIn(('GET', '/api/instance/profile'), call_pairs)
        self.assertIn(('POST', '/api/users'), call_pairs)
        self.assertIn(('POST', '/api/auth/signin'), call_pairs)
        self.assertIn(('PATCH', '/api/instance/settings/GENERAL'), call_pairs)
        self.assertIn(('GET', '/api/users'), call_pairs)
        self.assertIn(('POST', '/api/auth/signout'), call_pairs)
        self.assertTrue(all(not c['lock_existed'] for c in calls))

        # Request bodies, header capture, and auth/signout configs passed via 0600 files; secrets NEVER in argv or logs
        create_call = next(c for c in calls if c['method'] == 'POST' and c['path'] == '/api/users')
        signin_call = next(c for c in calls if c['path'] == '/api/auth/signin')
        patch_call = next(c for c in calls if c['method'] == 'PATCH' and c['path'] == '/api/instance/settings/GENERAL')
        list_call = next(c for c in calls if c['method'] == 'GET' and c['path'] == '/api/users')
        signout_call = next(c for c in calls if c['path'] == '/api/auth/signout')
        self.assertEqual(create_call['data_file_modes'], [0o600])
        self.assertEqual(signin_call['data_file_modes'], [0o600])
        self.assertEqual(signin_call['dump_header_mode'], 0o600)
        self.assertEqual(patch_call['data_file_modes'], [0o600])
        self.assertEqual(patch_call['config_modes'], [0o600])
        self.assertTrue(patch_call['has_auth_header'])
        self.assertEqual(list_call['config_modes'], [0o600])
        self.assertTrue(list_call['has_auth_header'])
        self.assertIn('pageSize=200', list_call['url'])
        self.assertEqual(signout_call['config_modes'], [0o600])
        self.assertTrue(signout_call['has_auth_header'])
        self.assertTrue(signout_call['has_refresh_cookie'])

        cmds_text = (self.fx.root / 'commands.jsonl').read_text()
        self.assertNotIn('initial-memos-secret-123', cmds_text)
        self.assertNotIn('mock-jwt-token-for-admin', cmds_text)
        self.assertNotIn('mock-refresh-token-for-admin', cmds_text)
        self.assertNotIn('initial-memos-secret-123', res.stdout + res.stderr)
        self.assertNotIn('mock-jwt-token-for-admin', res.stdout + res.stderr)
        self.assertNotIn('mock-refresh-token-for-admin', res.stdout + res.stderr)
        self.assertFalse(list((self.fx.root / 'tmp/scratch').glob('memos-api-*')))

        # Readiness checked BEFORE lock written
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8409/healthz' and not p['lock_existed'] for p in probes))
        self.assertTrue((self.fx.root / 'install/.memos.lock').exists())

    def test_fresh_install_without_base_domain_omits_instance_url_and_reconciles_later(self):
        res = self.fx.run('install', TEST_BASE_DOMAIN='')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        env_cfg = self.fx.root / 'etc/memos/memos.env'
        active_lines = [l.strip() for l in env_cfg.read_text().splitlines() if l.strip() and not l.strip().startswith('#')]
        self.assertFalse(any(l.startswith('MEMOS_INSTANCE_URL=') for l in active_lines))
        self.assertIn('MEMOS_ADDR=127.0.0.1', active_lines)
        self.assertIn('MEMOS_PORT=8402', active_lines)

        # Update once a base domain becomes available -> populates MEMOS_INSTANCE_URL
        res2 = self.fx.run('update', TEST_BASE_DOMAIN='first.example.test')
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertIn('MEMOS_INSTANCE_URL=https://memos.first.example.test', env_cfg.read_text())

        # Base domain changes while still AetherFlow-managed -> reconciles to new domain
        res3 = self.fx.run('update', TEST_BASE_DOMAIN='second.example.test')
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        env_text3 = env_cfg.read_text()
        self.assertIn('MEMOS_INSTANCE_URL=https://memos.second.example.test', env_text3)
        self.assertNotIn('MEMOS_INSTANCE_URL=https://memos.first.example.test', env_text3)

        # Operator customizes MEMOS_INSTANCE_URL -> preserved across subsequent domain changes
        env_cfg.write_text(env_text3.replace('MEMOS_INSTANCE_URL=https://memos.second.example.test', 'MEMOS_INSTANCE_URL=https://notes.custom.org'))
        res4 = self.fx.run('update', TEST_BASE_DOMAIN='third.example.test')
        self.assertEqual(res4.returncode, 0, res4.stdout + res4.stderr)
        env_text4 = env_cfg.read_text()
        self.assertIn('MEMOS_INSTANCE_URL=https://notes.custom.org', env_text4)
        self.assertNotIn('https://memos.third.example.test', env_text4)

    def test_seed_profile_and_extra_user_failures_roll_back_cleanly(self):
        for fail_mode in (
            'profile',
            'missing_needs_setup',
            'non_bool_needs_setup',
            'already_setup',
            'seed_user',
            'bad_create_role',
            'missing_create_role',
            'bad_create_username',
            'signin',
            'disable_signup',
            'disable_signup_unconfirmed',
            'extra_user',
            'list_users_paginated',
            'list_users_fail',
        ):
            with self.subTest(fail_mode=fail_mode):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                res = fx.run('install', TEST_FAILURE=fail_mode)
                self.assertNotEqual(res.returncode, 0, f'Expected failure for {fail_mode}')
                self.assertFalse((fx.root / 'install/.memos.lock').exists())
                self.assertFalse((fx.root / 'opt/memos').exists())
                self.assertFalse((fx.root / 'etc/memos').exists())
                self.assertFalse((fx.root / 'var/lib/memos').exists())
                self.assertFalse((fx.root / 'users/memos').exists())
                self.assertFalse((fx.root / 'etc/systemd/system/af-memos.service').exists())
                self.assertFalse((fx.root / 'usr/local/bin/memos').exists())
                self.assertFalse((fx.root / 'systemd-state/af-memos.active').exists())
                self.assertFalse(list((fx.root / 'tmp/scratch').glob('memos-api-*')))

    def test_secret_tmpdir_cleaned_even_when_rollback_is_incomplete(self):
        res = self.fx.run('install', TEST_FAILURE='disable_signup', TEST_FAIL_STOP_ON_ROLLBACK='1')
        self.assertNotEqual(res.returncode, 0)
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())
        # Even though quiesce_services_for_rollback aborted before AF_ARCHIVE_ROLLBACK_HOOK,
        # memos_api_fail explicitly deleted MEMOS_API_TMPDIR (auth.curl / signout.curl) before exiting.
        self.assertFalse(list((self.fx.root / 'tmp/scratch').glob('memos-api-*')))

    def test_failed_fresh_install_preserves_preexisting_dirs_and_user(self):
        # Pre-create /var/lib/memos sentinel, /etc/memos sentinel, and memos user
        (self.fx.root / 'var/lib/memos').mkdir(parents=True, exist_ok=True)
        (self.fx.root / 'var/lib/memos').chmod(0o750)
        self.fx.set_owner(self.fx.root / 'var/lib/memos', 'memos', 'memos')
        (self.fx.root / 'var/lib/memos/operator.sentinel').write_text('keep\n')
        (self.fx.root / 'etc/memos').mkdir(parents=True, exist_ok=True)
        (self.fx.root / 'etc/memos/custom.note').write_text('keep\n')
        (self.fx.root / 'users/memos').touch()

        res = self.fx.run('install', TEST_FAILURE='disable_signup')
        self.assertNotEqual(res.returncode, 0)
        self.assertTrue((self.fx.root / 'var/lib/memos/operator.sentinel').is_file())
        self.assertTrue((self.fx.root / 'etc/memos/custom.note').is_file())
        self.assertTrue((self.fx.root / 'users/memos').exists())
        self.assertFalse((self.fx.root / 'etc/memos/memos.env').exists())
        self.assertFalse((self.fx.root / 'opt/memos').exists())

    def test_existing_unseeded_sqlite_db_is_seeded_before_lock(self):
        # Pre-create a non-empty SQLite DB containing tables but 0 users (needsSetup=true)
        db_path = self.fx.root / 'var/lib/memos/memos_prod.db'
        db_path.parent.mkdir(parents=True, exist_ok=True)
        self.fx.set_owner(db_path.parent, 'memos', 'memos')
        conn = sqlite3.connect(db_path)
        conn.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
        conn.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
        conn.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
        conn.commit()
        conn.close()
        self.fx.set_owner(db_path, 'memos', 'memos')
        self.assertGreater(db_path.stat().st_size, 0)

        res = self.fx.run('install')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual(self.fx.memos_users(), {'admin': ('initial-memos-secret-123', 'ADMIN')})
        self.assertIs(self.fx.memos_general_setting().get('disallowUserRegistration'), True)
        self.assertEqual(self.fx.memos_refresh_tokens(), [])
        self.assertTrue((self.fx.root / 'install/.memos.lock').exists())

    def test_update_preserves_operator_config_db_and_handles_password_rotation(self):
        res1 = self.fx.run('install', TEST_VERSION='26.11.2', AF_APP_PORT='8402')
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.2')

        # Simulate operator edits and WAL/SHM presence
        env_cfg = self.fx.root / 'etc/memos/memos.env'
        env_cfg.write_text(env_cfg.read_text() + 'MEMOS_LOG_LEVEL=debug\n# operator note\n')
        (self.fx.root / 'var/lib/memos/memos_prod.db-wal').write_bytes(b'wal-v1')
        (self.fx.root / 'var/lib/memos/memos_prod.db-shm').write_bytes(b'shm-v1')
        (self.fx.root / 'memos-api-calls.jsonl').unlink(missing_ok=True)

        # Update to 26.11.3 with port change and different MASTER_PASS
        res2 = self.fx.run(
            'update',
            TEST_VERSION='26.11.3',
            AF_APP_PORT='8415',
            MASTER_PASS='different-master-pass',
            AF_CONFIG_PASS='ignored-on-update',
            AF_KEEP_EXISTING_SECRETS='1',
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.3')

        env_text = env_cfg.read_text()
        self.assertIn('MEMOS_ADDR=127.0.0.1', env_text)
        self.assertIn('MEMOS_PORT=8415', env_text)
        self.assertNotIn('MEMOS_PORT=8402', env_text)
        self.assertIn('MEMOS_LOG_LEVEL=debug', env_text)
        self.assertIn('# operator note', env_text)
        # Must NOT re-seed or mutate existing host account; password differs so signin fails
        # and verification succeeds via read-only private DB copy as memos user.
        call_pairs2 = [(c['method'], c['path']) for c in self.fx.api_calls()]
        self.assertIn(('GET', '/api/instance/profile'), call_pairs2)
        self.assertNotIn(('POST', '/api/users'), call_pairs2)
        self.assertNotIn(('PATCH', '/api/instance/settings/GENERAL'), call_pairs2)
        self.assertEqual(self.fx.memos_users(), {'admin': ('initial-memos-secret-123', 'ADMIN')})
        self.assertIs(self.fx.memos_general_setting().get('disallowUserRegistration'), True)

        # AF_KEEP_EXISTING_SECRETS=1 wins over AF_FORCE_PASSWORD_ROTATION=1 (developer guide)
        res_keep_wins = self.fx.run(
            'reinstall',
            TEST_VERSION='26.11.3',
            AF_APP_PORT='8415',
            AF_KEEP_EXISTING_SECRETS='1',
            AF_FORCE_PASSWORD_ROTATION='1',
            AF_CONFIG_PASS='ignored-because-keep-wins',
        )
        self.assertEqual(res_keep_wins.returncode, 0, res_keep_wins.stdout + res_keep_wins.stderr)
        self.assertEqual(self.fx.memos_users(), {'admin': ('initial-memos-secret-123', 'ADMIN')})

        # Non-forced AF_CONFIG_PASS with AF_KEEP_EXISTING_SECRETS=0 warns accurately and preserves DB
        (self.fx.root / 'memos-api-calls.jsonl').unlink(missing_ok=True)
        res3 = self.fx.run(
            'reinstall',
            TEST_VERSION='26.11.3',
            AF_APP_PORT='8415',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='requested-new-pass',
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        call_pairs3 = [(c['method'], c['path']) for c in self.fx.api_calls()]
        self.assertIn(('GET', '/api/instance/profile'), call_pairs3)
        self.assertNotIn(('POST', '/api/users'), call_pairs3)
        self.assertEqual(self.fx.memos_users(), {'admin': ('initial-memos-secret-123', 'ADMIN')})
        self.assertNotIn('requested-new-pass', res3.stdout + res3.stderr)
        log_text = (self.fx.root / 'var/log/aetherflow/install-memos.log').read_text()
        self.assertIn('automated password rotation is not supported', log_text)
        self.assertNotIn('no offline password-reset CLI', log_text)

        # Explicit AF_FORCE_PASSWORD_ROTATION=1 with AF_KEEP_EXISTING_SECRETS=0 refuses BEFORE
        # apt-get / download / systemctl stop and preserves existing DB/service
        cmd_log = self.fx.root / 'commands.jsonl'
        cmd_offset = len(cmd_log.read_text()) if cmd_log.exists() else 0
        res4 = self.fx.run(
            'reinstall',
            TEST_VERSION='26.11.3',
            AF_APP_PORT='8415',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_FORCE_PASSWORD_ROTATION='1',
            AF_CONFIG_PASS='forced-new-pass',
        )
        self.assertNotEqual(res4.returncode, 0)
        self.assertIn('Cannot force-rotate', res4.stdout + res4.stderr)
        self.assertNotIn('forced-new-pass', res4.stdout + res4.stderr)
        new_cmds = cmd_log.read_text()[cmd_offset:]
        self.assertNotIn('"apt-get"', new_cmds)
        self.assertNotIn('"curl"', new_cmds)
        self.assertNotIn('"systemctl"', new_cmds)
        self.assertEqual(self.fx.memos_users(), {'admin': ('initial-memos-secret-123', 'ADMIN')})
        self.assertTrue((self.fx.root / 'systemd-state/af-memos.active').exists())

    def test_non_sqlite_driver_and_in_memory_dsn_refused_before_mutation(self):
        for label, env_body in (
            ('postgres', 'MEMOS_DRIVER=postgres\nMEMOS_DSN=postgres://user:pass@127.0.0.1/memos\n'),
            ('mysql', 'MEMOS_DRIVER=mysql\nMEMOS_DSN=user:pass@tcp(127.0.0.1:3306)/memos\n'),
            ('memory_colon', 'MEMOS_DRIVER=sqlite\nMEMOS_DSN=:memory:\n'),
            ('memory_uri', 'MEMOS_DRIVER=sqlite\nMEMOS_DSN=file::memory:?cache=shared\n'),
            ('memory_mode', 'MEMOS_DRIVER=sqlite\nMEMOS_DSN=file:/var/lib/memos/x.db?mode=memory\n'),
            ('relative_dsn', 'MEMOS_DRIVER=sqlite\nMEMOS_DSN=relative.db\n'),
        ):
            with self.subTest(case=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                env_path = fx.root / 'etc/memos/memos.env'
                env_path.parent.mkdir(parents=True, exist_ok=True)
                env_path.write_text(env_body)
                res = fx.run('update')
                self.assertNotEqual(res.returncode, 0, f'Expected refusal for {label}')
                self.assertFalse((fx.root / 'opt/memos').exists())
                # Must refuse before any curl download
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"curl"', cmds)

    def test_custom_sqlite_file_uri_non_db_suffix_and_demo_mode_rollback_wal_shm(self):
        # 1. Non-.db suffix with file: URI and ?query params
        self.assertEqual(self.fx.run('install', TEST_VERSION='26.11.2').returncode, 0)
        custom_db = self.fx.root / 'var/lib/memos/custom.sqlite'
        shutil.copyfile(self.fx.root / 'var/lib/memos/memos_prod.db', custom_db)
        self.fx.set_owner(custom_db, 'memos', 'memos')
        custom_wal = Path(str(custom_db) + '-wal')
        custom_shm = Path(str(custom_db) + '-shm')
        custom_wal.write_bytes(b'custom-wal-before')
        custom_shm.write_bytes(b'custom-shm-before')
        old_custom_bytes = custom_db.read_bytes()

        env_cfg = self.fx.root / 'etc/memos/memos.env'
        env_cfg.write_text(
            env_cfg.read_text() + f'MEMOS_DSN=file:{custom_db}\n'
        )
        r_fail = self.fx.run(
            'update',
            TEST_VERSION='26.11.3',
            TEST_FAILURE='readiness',
            TEST_CORRUPT_DB_ON_START='1',
        )
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertEqual(custom_db.read_bytes(), old_custom_bytes)
        self.assertEqual(custom_wal.read_bytes(), b'custom-wal-before')
        self.assertEqual(custom_shm.read_bytes(), b'custom-shm-before')
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.2')

        # 2. MEMOS_DEMO=true resolves memos_demo.db (+ -wal/-shm)
        fx2 = MemosFixture()
        self.addCleanup(fx2.close)
        self.assertEqual(fx2.run('install', TEST_VERSION='26.11.2').returncode, 0)
        demo_db = fx2.root / 'var/lib/memos/memos_demo.db'
        shutil.copyfile(fx2.root / 'var/lib/memos/memos_prod.db', demo_db)
        fx2.set_owner(demo_db, 'memos', 'memos')
        demo_wal = Path(str(demo_db) + '-wal')
        demo_shm = Path(str(demo_db) + '-shm')
        demo_wal.write_bytes(b'demo-wal-v1')
        demo_shm.write_bytes(b'demo-shm-v1')
        old_demo_bytes = demo_db.read_bytes()
        env2 = fx2.root / 'etc/memos/memos.env'
        env2.write_text(env2.read_text() + 'MEMOS_DEMO=true\n')
        r_demo_fail = fx2.run(
            'update',
            TEST_VERSION='26.11.3',
            TEST_FAILURE='readiness',
            TEST_CORRUPT_DB_ON_START='1',
        )
        self.assertNotEqual(r_demo_fail.returncode, 0)
        self.assertEqual(demo_db.read_bytes(), old_demo_bytes)
        self.assertEqual(demo_wal.read_bytes(), b'demo-wal-v1')
        self.assertEqual(demo_shm.read_bytes(), b'demo-shm-v1')

    def test_large_release_json_and_asset_url_from_release_json(self):
        # >140 KB RELEASE_JSON (160 KB) + custom asset URL differing from computed fallback
        custom_url = 'https://github.com/usememos/memos/releases/download/26.11.3-repack/memos_26.11.3_linux_amd64.tar.gz'
        res = self.fx.run(
            'install',
            TEST_VERSION='26.11.3',
            TEST_RELEASE_JSON_PADDING_KB='160',
            TEST_CUSTOM_ASSET_URL=custom_url,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.3')
        cmds = (self.fx.root / 'commands.jsonl').read_text()
        self.assertIn(custom_url, cmds)

    def test_checksum_mismatch_and_missing_digest_fail_before_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='26.11.2').returncode, 0)
        old_bin = (self.fx.root / 'opt/memos/memos').read_text()

        # Bad GitHub asset digest -> fail closed before mutation
        r_bad = self.fx.run('update', TEST_VERSION='26.11.3', TEST_DIGEST_MODE='bad_release_json')
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.2')
        self.assertEqual((self.fx.root / 'opt/memos/memos').read_text(), old_bin)
        self.assertTrue((self.fx.root / 'systemd-state/af-memos.active').exists())

        # Missing digest + missing checksums.txt -> fail closed
        r_missing = self.fx.run('update', TEST_VERSION='26.11.3', TEST_DIGEST_MODE='missing_digest')
        self.assertNotEqual(r_missing.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.2')

        # Bad checksums.txt -> fail closed
        r_bad_txt = self.fx.run('update', TEST_VERSION='26.11.3', TEST_DIGEST_MODE='bad_checksums_txt')
        self.assertNotEqual(r_bad_txt.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.2')

        # Valid checksums.txt fallback -> succeeds
        r_ok_txt = self.fx.run('update', TEST_VERSION='26.11.3', TEST_DIGEST_MODE='checksums_txt')
        self.assertEqual(r_ok_txt.returncode, 0, r_ok_txt.stdout + r_ok_txt.stderr)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.3')

    def test_downgrade_refused_unless_explicitly_allowed(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='26.11.3').returncode, 0)
        r_deny = self.fx.run('update', TEST_VERSION='26.11.2', AF_TARGET_VERSION='26.11.2')
        self.assertNotEqual(r_deny.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.3')

        r_allow = self.fx.run('update', TEST_VERSION='26.11.2', AF_TARGET_VERSION='26.11.2', AF_ALLOW_DOWNGRADE='1')
        self.assertEqual(r_allow.returncode, 0, r_allow.stdout + r_allow.stderr)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.2')

    def test_failed_activation_rolls_back_binary_config_and_sqlite_wal_shm(self):
        # Fresh install readiness failure leaves no lock, binary, config, dirs, or user
        r_fresh_fail = self.fx.run('install', TEST_FAILURE='readiness')
        self.assertNotEqual(r_fresh_fail.returncode, 0)
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())
        self.assertFalse((self.fx.root / 'opt/memos').exists())
        self.assertFalse((self.fx.root / 'etc/memos').exists())
        self.assertFalse((self.fx.root / 'var/lib/memos').exists())
        self.assertFalse((self.fx.root / 'users/memos').exists())
        self.assertFalse((self.fx.root / 'usr/local/bin/memos').exists())

        # Healthy 26.11.2 install
        self.assertEqual(self.fx.run('install', TEST_VERSION='26.11.2', AF_APP_PORT='8402').returncode, 0)
        old_bin = (self.fx.root / 'opt/memos/memos').read_text()
        old_env = (self.fx.root / 'etc/memos/memos.env').read_text()
        db_file = self.fx.root / 'var/lib/memos/memos_prod.db'
        db_wal = self.fx.root / 'var/lib/memos/memos_prod.db-wal'
        db_shm = self.fx.root / 'var/lib/memos/memos_prod.db-shm'
        old_db_bytes = db_file.read_bytes()
        db_wal.write_bytes(b'memos-wal-before')
        db_shm.write_bytes(b'memos-shm-before')

        # Update to 26.11.3 fails readiness after simulated partial migration corruption
        r_fail = self.fx.run(
            'update',
            TEST_VERSION='26.11.3',
            AF_APP_PORT='8499',
            TEST_FAILURE='readiness',
            TEST_CORRUPT_DB_ON_START='1',
        )
        self.assertNotEqual(r_fail.returncode, 0)

        # Verify full rollback of binary, receipt, memos.env, SQLite DB + WAL/SHM, and active service
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.2')
        self.assertEqual((self.fx.root / 'opt/memos/memos').read_text(), old_bin)
        self.assertEqual((self.fx.root / 'etc/memos/memos.env').read_text(), old_env)
        self.assertEqual(db_file.read_bytes(), old_db_bytes)
        self.assertEqual(db_wal.read_bytes(), b'memos-wal-before')
        self.assertEqual(db_shm.read_bytes(), b'memos-shm-before')
        self.assertTrue((self.fx.root / 'systemd-state/af-memos.active').exists())

    def test_retained_uninstall_reinstall_and_delete_data_purge(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='26.11.2').returncode, 0)
        self.assertEqual(self.fx.run('update', TEST_VERSION='26.11.3').returncode, 0)
        (self.fx.root / 'var/lib/memos/operator-data.sentinel').write_text('keep-me\n')

        # Retained uninstall (default DELETE_DATA=false)
        r_ret = self.fx.run('remove', DELETE_DATA='false')
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
        self.assertFalse((self.fx.root / 'etc/systemd/system/af-memos.service').exists())
        self.assertFalse((self.fx.root / 'opt/memos').exists())
        self.assertFalse((self.fx.root / 'usr/local/bin/memos').exists())
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())
        self.assertTrue((self.fx.root / 'install/.memos.retained').exists())
        self.assertTrue((self.fx.root / 'var/lib/memos/operator-data.sentinel').exists())
        self.assertTrue((self.fx.root / 'var/lib/memos/memos_prod.db').exists())
        self.assertTrue((self.fx.root / 'etc/memos/memos.env').exists())
        self.assertTrue((self.fx.root / 'users/memos').exists())

        # Reinstall after retained uninstall verifies profile + existing admin via GET /api/users/{name} and preserves DB + sentinel
        (self.fx.root / 'memos-api-calls.jsonl').unlink(missing_ok=True)
        r_re = self.fx.run('install', TEST_VERSION='26.11.3')
        self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)
        re_pairs = [(c['method'], c['path']) for c in self.fx.api_calls()]
        self.assertEqual(
            re_pairs,
            [
                ('GET', '/api/instance/profile'),
                ('POST', '/api/auth/signin'),
                ('GET', '/api/users/admin'),
                ('POST', '/api/auth/signout'),
                ('GET', '/api/instance/profile'),
            ],
        )
        self.assertEqual(self.fx.memos_refresh_tokens(), [])
        self.assertTrue((self.fx.root / 'var/lib/memos/operator-data.sentinel').exists())
        self.assertEqual(self.fx.memos_users(), {'admin': ('initial-memos-secret-123', 'ADMIN')})

        # Full purge (DELETE_DATA=true)
        r_purge = self.fx.run('remove', DELETE_DATA='true')
        self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
        self.assertFalse((self.fx.root / 'opt/memos').exists())
        self.assertFalse(list((self.fx.root / 'opt').glob('memos.af-backup.*')))
        self.assertFalse((self.fx.root / 'var/lib/memos').exists())
        self.assertFalse((self.fx.root / 'etc/memos').exists())
        self.assertFalse((self.fx.root / 'users/memos').exists())
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())
        self.assertFalse((self.fx.root / 'install/.memos.retained').exists())

    def test_remover_does_not_follow_symlinked_opt_memos(self):
        outside = self.fx.root / 'srv/outside-target'
        outside.mkdir(parents=True, exist_ok=True)
        victim = outside / '.af-version'
        victim.write_text('do-not-delete\n')
        opt_memos = self.fx.root / 'opt/memos'
        opt_memos.parent.mkdir(parents=True, exist_ok=True)
        opt_memos.symlink_to(outside, target_is_directory=True)

        res = self.fx.run('remove', DELETE_DATA='false')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse(opt_memos.is_symlink())
        self.assertTrue(victim.is_file())
        self.assertEqual(victim.read_text(), 'do-not-delete\n')

    def test_unmanaged_usr_local_bin_memos_is_never_clobbered(self):
        unmanaged = self.fx.root / 'usr/local/bin/memos'
        unmanaged.write_text('#!/bin/sh\necho custom\n')
        unmanaged.chmod(0o755)

        self.assertEqual(self.fx.run('install').returncode, 0)
        self.assertFalse(unmanaged.is_symlink())
        self.assertIn('echo custom', unmanaged.read_text())

        self.assertEqual(self.fx.run('remove', DELETE_DATA='true').returncode, 0)
        self.assertTrue(unmanaged.is_file())
        self.assertIn('echo custom', unmanaged.read_text())

    def test_port_credential_validation_ipv6_bracketing_and_non_loopback_seeding(self):
        for bad_port in ('80', '1023', '65536', 'notaport'):
            r = self.fx.run('install', AF_APP_PORT=bad_port)
            self.assertNotEqual(r.returncode, 0, f'Expected failure for port {bad_port}')

        # Unmappable / non-ASCII usernames refused BEFORE apt-get or mutation
        # (including invalid chars past index 36, validated BEFORE truncation)
        for bad_user in ('___', '---', 'bad!user', 'user.name', 'admín', 'a' * 36 + '!bad', 'a' * 36 + 'é'):
            fx_u = MemosFixture()
            self.addCleanup(fx_u.close)
            r = fx_u.run('install', MASTER_USER=bad_user)
            self.assertNotEqual(r.returncode, 0, f'Expected failure for username {bad_user}')
            self.assertFalse((fx_u.root / 'opt/memos').exists())
            cmds_u = (fx_u.root / 'commands.jsonl').read_text() if (fx_u.root / 'commands.jsonl').exists() else ''
            self.assertNotIn('"apt-get"', cmds_u)

        # Valid >36 ASCII username truncates cleanly to 36 characters
        fx_long_u = MemosFixture()
        self.addCleanup(fx_long_u.close)
        r_long_u = fx_long_u.run('install', MASTER_USER='a' * 40)
        self.assertEqual(r_long_u.returncode, 0, r_long_u.stdout + r_long_u.stderr)
        self.assertEqual(fx_long_u.memos_users(), {'a' * 36: ('initial-memos-secret-123', 'ADMIN')})

        # Password validation before apt-get/download/mutation: empty, >72 UTF-8 bytes, control chars
        for label, bad_pass in (
            ('empty', ''),
            ('73_ascii_bytes', 'a' * 73),
            ('multibyte_over_72_bytes', 'é' * 37),  # 37 chars = 74 UTF-8 bytes
            ('newline', 'good\npass'),
            ('tab', 'good\tpass'),
            ('bell', 'good\x07pass'),
        ):
            with self.subTest(bad_pass=label):
                fx_p = MemosFixture()
                self.addCleanup(fx_p.close)
                r = fx_p.run('install', MASTER_PASS=bad_pass)
                self.assertNotEqual(r.returncode, 0, f'Expected failure for password {label}')
                self.assertFalse((fx_p.root / 'opt/memos').exists())
                cmds = (fx_p.root / 'commands.jsonl').read_text() if (fx_p.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('releases/download', cmds)

        # Malformed bind addresses rejected (including host:port, :::::, invalid octets, zone id)
        for bad_bind in ('[::1', '::1]', '[127.0.0.1]', '[]', '127.0.0.1 bad', '127.0.0.1:8080', ':::::', '999.999.999.999', 'fe80::1%eth0'):
            r = self.fx.run('install', AF_BIND_ADDRESS=bad_bind)
            self.assertNotEqual(r.returncode, 0, f'Expected failure for bind {bad_bind}')

        # Leading-zero port canonicalized (08402 -> 8402) and bare IPv6 loopback ::1 -> [::1]
        r_v6 = self.fx.run('install', AF_APP_PORT='08402', AF_BIND_ADDRESS='::1')
        self.assertEqual(r_v6.returncode, 0, r_v6.stdout + r_v6.stderr)
        env_v6 = (self.fx.root / 'etc/memos/memos.env').read_text()
        self.assertIn('MEMOS_ADDR=[::1]', env_v6)
        self.assertIn('MEMOS_PORT=8402', env_v6)
        self.assertNotIn('MEMOS_PORT=08402', env_v6)
        self.assertIn(f'ExecStart={self.fx.root}/opt/memos/memos --addr=[::1] --port=8402', (self.fx.root / 'etc/systemd/system/af-memos.service').read_text())
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://[::1]:8402/healthz' for p in probes))

        # Unspecified IPv6 in expanded form (0:0:0:0:0:0:0:0) -> seeds on 127.0.0.1 first,
        # reconciles to [::], and probes [::1]
        fx_v6_any = MemosFixture()
        self.addCleanup(fx_v6_any.close)
        r_v6_any = fx_v6_any.run('install', AF_APP_PORT='8402', AF_BIND_ADDRESS='0:0:0:0:0:0:0:0')
        self.assertEqual(r_v6_any.returncode, 0, r_v6_any.stdout + r_v6_any.stderr)
        self.assertIn('MEMOS_ADDR=[::]', (fx_v6_any.root / 'etc/memos/memos.env').read_text())
        restarts_v6 = fx_v6_any.restarts()
        self.assertEqual([r['addr'] for r in restarts_v6], ['127.0.0.1', '[::]'])
        self.assertIn('--addr=127.0.0.1 --port=8402', restarts_v6[0]['exec_start'])
        self.assertIn('--addr=[::] --port=8402', restarts_v6[1]['exec_start'])
        v6_calls = fx_v6_any.api_calls()
        self.assertTrue(all(c['active_addr'] == '127.0.0.1' for c in v6_calls[:-1]))
        self.assertEqual(v6_calls[-1]['path'], '/api/instance/profile')
        probes_v6_any = [json.loads(l) for l in (fx_v6_any.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://[::1]:8402/healthz' for p in probes_v6_any))

        # Wildcard IPv4 0.0.0.0 -> seeds on 127.0.0.1 first, then reconciles to 0.0.0.0 and probes 127.0.0.1
        fx_v4_any = MemosFixture()
        self.addCleanup(fx_v4_any.close)
        r_v4_any = fx_v4_any.run('install', AF_APP_PORT='8402', AF_BIND_ADDRESS='0.0.0.0')
        self.assertEqual(r_v4_any.returncode, 0, r_v4_any.stdout + r_v4_any.stderr)
        self.assertIn('MEMOS_ADDR=0.0.0.0', (fx_v4_any.root / 'etc/memos/memos.env').read_text())
        restarts_v4 = fx_v4_any.restarts()
        self.assertEqual([r['addr'] for r in restarts_v4], ['127.0.0.1', '0.0.0.0'])
        self.assertIn('--addr=127.0.0.1 --port=8402', restarts_v4[0]['exec_start'])
        self.assertIn('--addr=0.0.0.0 --port=8402', restarts_v4[1]['exec_start'])
        v4_calls = fx_v4_any.api_calls()
        self.assertTrue(all(c['active_addr'] == '127.0.0.1' for c in v4_calls[:-1]))
        self.assertEqual(v4_calls[-1]['path'], '/api/instance/profile')

    def test_arm64_and_pre_26_10_versions_refused(self):
        self.fx.build_release('26.11.3', arch='linux_arm64', wrapped=True)
        res = self.fx.run('install', TEST_ARCH='arm64')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.3')
        cmds = (self.fx.root / 'commands.jsonl').read_text()
        self.assertIn('memos_26.11.3_linux_arm64.tar.gz', cmds)

        # Versions < 26.10.0 (pre-CalVer /api/v1 releases) must be refused before download/mutation
        for old_ver, prefix in (('0.31.0', 'v'), ('26.9.9', '')):
            with self.subTest(old_ver=old_ver):
                fx2 = MemosFixture()
                self.addCleanup(fx2.close)
                res2 = fx2.run(
                    'install',
                    TEST_VERSION=old_ver,
                    TEST_TAG_PREFIX=prefix,
                    AF_TARGET_VERSION=f'{prefix}{old_ver}',
                )
                self.assertNotEqual(res2.returncode, 0, f'Expected refusal for {old_ver}')
                self.assertIn('26.10.0', res2.stdout + res2.stderr)
                self.assertFalse((fx2.root / 'opt/memos').exists())
                cmds2 = (fx2.root / 'commands.jsonl').read_text() if (fx2.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds2)
                self.assertNotIn('releases/download', cmds2)

    def test_operator_paths_refused_pre_mutation_and_no_chown_on_preexisting_dir(self):
        # 1. Refusal pre-mutation (before apt-get/curl) for shared roots, widened system
        # subtrees, leading // bypasses, /run, PrivateTmp/ProtectHome subtrees, unsafe chars,
        # MEMOS_UNIX_SOCK, and vfs=memdb
        unsafe_cases = [
            ('root', 'MEMOS_DATA=/\n'),
            ('etc', 'MEMOS_DATA=/etc\n'),
            ('etc_ssl', 'MEMOS_DATA=/etc/ssl\n'),
            ('etc_memos', 'MEMOS_DATA=/etc/memos\n'),
            ('opt', 'MEMOS_DATA=/opt\n'),
            ('opt_aetherflow', 'MEMOS_DATA=/opt/AetherFlow\n'),
            ('opt_memos_data', 'MEMOS_DATA=/opt/memos-data\n'),
            ('usr', 'MEMOS_DATA=/usr\n'),
            ('usr_local', 'MEMOS_DATA=/usr/local\n'),
            ('run', 'MEMOS_DATA=/run\n'),
            ('run_memos', 'MEMOS_DATA=/run/memos\n'),
            ('var_run_memos', 'MEMOS_DATA=/var/run/memos\n'),
            ('bin_sub', 'MEMOS_DATA=/bin/memos\n'),
            ('sbin_sub', 'MEMOS_DATA=/sbin/memos\n'),
            ('lib_sub', 'MEMOS_DATA=/lib/memos\n'),
            ('lib64_sub', 'MEMOS_DATA=/lib64/memos\n'),
            ('boot_sub', 'MEMOS_DATA=/boot/memos\n'),
            ('install_sub', 'MEMOS_DATA=/install/memos\n'),
            ('var', 'MEMOS_DATA=/var\n'),
            ('var_lib', 'MEMOS_DATA=/var/lib\n'),
            ('var_lib_mysql', 'MEMOS_DATA=/var/lib/mysql\n'),
            ('var_lib_memoserv', 'MEMOS_DATA=/var/lib/memoserv\n'),
            ('var_log', 'MEMOS_DATA=/var/log\n'),
            ('var_log_memos', 'MEMOS_DATA=/var/log/memos\n'),
            ('var_www_html', 'MEMOS_DATA=/var/www/html\n'),
            ('var_backups', 'MEMOS_DATA=/var/backups\n'),
            ('var_cache_memos', 'MEMOS_DATA=/var/cache/memos\n'),
            ('var_spool_memos', 'MEMOS_DATA=/var/spool/memos\n'),
            ('var_opt_memos', 'MEMOS_DATA=/var/opt/memos\n'),
            ('var_local_memos', 'MEMOS_DATA=/var/local/memos\n'),
            ('var_mail_memos', 'MEMOS_DATA=/var/mail/memos\n'),
            ('snap_memos', 'MEMOS_DATA=/snap/memos\n'),
            ('var_tmp', 'MEMOS_DATA=/var/tmp\n'),
            ('tmp', 'MEMOS_DATA=/tmp\n'),
            ('srv', 'MEMOS_DATA=/srv\n'),
            ('data', 'MEMOS_DATA=/data\n'),
            ('mnt', 'MEMOS_DATA=/mnt\n'),
            ('media', 'MEMOS_DATA=/media\n'),
            ('home', 'MEMOS_DATA=/home\n'),
            ('root_dir', 'MEMOS_DATA=/root\n'),
            ('mnt_child', 'MEMOS_DATA=/mnt/storage\n'),
            ('media_child', 'MEMOS_DATA=/media/usb\n'),
            ('home_child', 'MEMOS_DATA=/home/alice\n'),
            ('under_tmp', 'MEMOS_DATA=/tmp/memos\n'),
            ('under_var_tmp', 'MEMOS_DATA=/var/tmp/memos\n'),
            ('under_home', 'MEMOS_DATA=/home/alice/memos\n'),
            ('under_root', 'MEMOS_DATA=/root/memos\n'),
            ('leading_double_slash_etc', 'MEMOS_DATA=//etc\n'),
            ('leading_double_slash_mnt', 'MEMOS_DATA=//mnt/storage\n'),
            ('leading_double_slash_tmp', 'MEMOS_DATA=//tmp/memos\n'),
            ('leading_double_slash_home', 'MEMOS_DATA=//home/alice/memos\n'),
            ('whitespace', 'MEMOS_DATA="/srv/my memos"\n'),
            ('percent', 'MEMOS_DATA=/srv/memos%n\n'),
            ('quote', 'MEMOS_DATA=/srv/memos"x\n'),
            ('dsn_vfs_memdb', 'MEMOS_DSN=file:/var/lib/memos/x.db?vfs=memdb\n'),
            ('dsn_parent_mnt_child', 'MEMOS_DSN=/mnt/storage/memos.db\n'),
            ('dsn_parent_var_lib', 'MEMOS_DSN=/var/lib/memos.db\n'),
            ('dsn_double_slash_etc_passwd', 'MEMOS_DSN=//etc/passwd\n'),
            ('dsn_file_four_slashes', 'MEMOS_DSN=file:////etc/passwd\n'),
            ('dsn_file_localhost', 'MEMOS_DSN=file://localhost/srv/memos/memos_prod.db\n'),
            ('dsn_file_localhost_double_slash', 'MEMOS_DSN=file://localhost//etc/passwd\n'),
            ('dsn_file_pct_double_slash', 'MEMOS_DSN=file:/%2fetc/passwd\n'),
            ('unix_sock', 'MEMOS_UNIX_SOCK=/var/lib/memos/memos.sock\n'),
        ]
        for label, body in unsafe_cases:
            with self.subTest(case=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(body)
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for {label}')
                self.assertFalse((fx.root / 'opt/memos').exists())
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)

        # 2. Pre-existing safe operator dir (/mnt/storage/memos) is NEVER chowned/chmodded;
        # writability is verified as memos user via runuser -u memos -- env -i ... test -w
        # honoring virtual ownership (Item 7).
        fx_ok = MemosFixture()
        self.addCleanup(fx_ok.close)
        op_dir = fx_ok.root / 'mnt/storage/memos'
        op_dir.mkdir(parents=True, exist_ok=True)
        op_dir.chmod(0o770)
        fx_ok.set_owner(op_dir, 'root', 'root')
        env_p = fx_ok.root / 'etc/memos/memos.env'
        env_p.parent.mkdir(parents=True, exist_ok=True)
        env_p.write_text(f'MEMOS_DATA={op_dir}\nMEMOS_DRIVER=sqlite\n')

        # Owned by root:root with mode 0770 -> NOT writable by memos (even without TEST_UNWRITABLE_PATHS)
        r_unw = fx_ok.run('install')
        self.assertNotEqual(r_unw.returncode, 0)
        self.assertIn('not writable', r_unw.stdout + r_unw.stderr)
        self.assertEqual(op_dir.stat().st_mode & 0o777, 0o770)
        cmds_unw = [json.loads(l) for l in (fx_ok.root / 'commands.jsonl').read_text().splitlines() if l.strip()]
        self.assertFalse(any(c['cmd'] == 'chown' and str(op_dir) in c['args'] for c in cmds_unw))

        # Group-owned by root:memos with mode 0770 -> writable by memos, keeps 0770 mode, never chowned,
        # and does NOT write .af-created-data-dir receipt (because dir pre-existed).
        fx_ok.set_owner(op_dir, 'root', 'memos')
        (fx_ok.root / 'commands.jsonl').unlink(missing_ok=True)
        r_ok = fx_ok.run('install')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertEqual(op_dir.stat().st_mode & 0o777, 0o770)
        self.assertFalse((fx_ok.root / 'etc/memos/.af-created-data-dir').exists())
        cmds_ok = [json.loads(l) for l in (fx_ok.root / 'commands.jsonl').read_text().splitlines() if l.strip()]
        self.assertFalse(any(c['cmd'] == 'chown' and str(op_dir) in c['args'] for c in cmds_ok))
        self.assertTrue(
            any(
                c['cmd'] == 'runuser' and '-w' in c['args'] and str(op_dir) in c['args']
                for c in cmds_ok
            )
        )

    def test_username_deterministic_mapping_and_final_progress(self):
        for raw_user, expected_user in (('john_doe', 'john-doe'), ('_admin', 'admin')):
            with self.subTest(raw_user=raw_user, expected_user=expected_user):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                res = fx.run('install', MASTER_USER=raw_user)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(fx.memos_users(), {expected_user: ('initial-memos-secret-123', 'ADMIN')})
                progress_100 = [l for l in res.stdout.splitlines() if '[PROGRESS:100]' in l]
                self.assertTrue(progress_100)
                self.assertIn(expected_user, progress_100[-1])
                self.assertNotIn('initial-memos-secret-123', progress_100[-1])

                # Subsequent update with same raw MASTER_USER verifies mapped admin cleanly
                res_up = fx.run('update', MASTER_USER=raw_user)
                self.assertEqual(res_up.returncode, 0, res_up.stdout + res_up.stderr)
                self.assertEqual(fx.memos_users(), {expected_user: ('initial-memos-secret-123', 'ADMIN')})

    def test_existing_unseeded_and_seeded_db_loopback_first_and_admin_verification(self):
        # Branch 1: Existing-but-unseeded DB + non-loopback bind (0.0.0.0) MUST start on 127.0.0.1 first
        fx1 = MemosFixture()
        self.addCleanup(fx1.close)
        db1 = fx1.root / 'var/lib/memos/memos_prod.db'
        db1.parent.mkdir(parents=True, exist_ok=True)
        fx1.set_owner(db1.parent, 'memos', 'memos')
        conn = sqlite3.connect(db1)
        conn.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
        conn.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
        conn.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
        conn.commit()
        conn.close()
        fx1.set_owner(db1, 'memos', 'memos')

        r1 = fx1.run('install', AF_BIND_ADDRESS='0.0.0.0')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual([r['addr'] for r in fx1.restarts()], ['127.0.0.1', '0.0.0.0'])
        # All seeding/verification calls happen on 127.0.0.1; only the final post-restart profile check runs on 0.0.0.0
        api_calls_1 = fx1.api_calls()
        self.assertTrue(all(c['active_addr'] == '127.0.0.1' for c in api_calls_1[:-1]))
        self.assertEqual(api_calls_1[-1]['path'], '/api/instance/profile')
        self.assertEqual(fx1.memos_users(), {'admin': ('initial-memos-secret-123', 'ADMIN')})
        self.assertIn('MEMOS_ADDR=0.0.0.0', (fx1.root / 'etc/memos/memos.env').read_text())

        # Branch 2: Existing seeded DB + non-loopback bind ALSO starts on 127.0.0.1 first,
        # verifies configured admin via GET /api/users/{name}, then reconciles to 0.0.0.0
        (fx1.root / 'memos-restarts.jsonl').unlink(missing_ok=True)
        (fx1.root / 'memos-api-calls.jsonl').unlink(missing_ok=True)
        r2 = fx1.run('update', AF_BIND_ADDRESS='0.0.0.0')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual([r['addr'] for r in fx1.restarts()], ['127.0.0.1', '0.0.0.0'])
        api_calls_2 = fx1.api_calls()
        self.assertTrue(all(c['active_addr'] == '127.0.0.1' for c in api_calls_2[:-1]))
        self.assertIn(('GET', '/api/users/admin'), [(c['method'], c['path']) for c in api_calls_2])
        self.assertEqual(fx1.memos_refresh_tokens(), [])

        # Branch 3 (fail-closed): Existing seeded DB taken over by another admin (configured admin absent)
        fx3 = MemosFixture()
        self.addCleanup(fx3.close)
        db3 = fx3.root / 'var/lib/memos/memos_prod.db'
        db3.parent.mkdir(parents=True, exist_ok=True)
        fx3.set_owner(db3.parent, 'memos', 'memos')
        conn3 = sqlite3.connect(db3)
        conn3.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
        conn3.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
        conn3.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
        conn3.execute("INSERT INTO user(username, display_name, password, role, row_status) VALUES ('evil-admin', 'evil-admin', 'pw', 'ADMIN', 'NORMAL')")
        conn3.commit()
        conn3.close()
        fx3.set_owner(db3, 'memos', 'memos')
        r3 = fx3.run('install', AF_BIND_ADDRESS='0.0.0.0')
        self.assertNotEqual(r3.returncode, 0)
        self.assertFalse((fx3.root / 'install/.memos.lock').exists())
        self.assertEqual([r['addr'] for r in fx3.restarts()], ['127.0.0.1'])

        # Branch 4 (fail-closed): Existing seeded DB where configured admin is only USER (not ADMIN)
        fx4 = MemosFixture()
        self.addCleanup(fx4.close)
        db4 = fx4.root / 'var/lib/memos/memos_prod.db'
        db4.parent.mkdir(parents=True, exist_ok=True)
        fx4.set_owner(db4.parent, 'memos', 'memos')
        conn4 = sqlite3.connect(db4)
        conn4.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
        conn4.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
        conn4.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
        conn4.execute("INSERT INTO user(username, display_name, password, role, row_status) VALUES ('admin', 'admin', 'initial-memos-secret-123', 'USER', 'NORMAL')")
        conn4.commit()
        conn4.close()
        fx4.set_owner(db4, 'memos', 'memos')
        r4 = fx4.run('install')
        self.assertNotEqual(r4.returncode, 0)
        self.assertFalse((fx4.root / 'install/.memos.lock').exists())

        # Branch 5 (fail-closed, Item 15): Existing seeded DB where admin row has row_status='ARCHIVED'
        fx5 = MemosFixture()
        self.addCleanup(fx5.close)
        db5 = fx5.root / 'var/lib/memos/memos_prod.db'
        db5.parent.mkdir(parents=True, exist_ok=True)
        fx5.set_owner(db5.parent, 'memos', 'memos')
        conn5 = sqlite3.connect(db5)
        conn5.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
        conn5.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
        conn5.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
        conn5.execute("INSERT INTO user(username, display_name, password, role, row_status) VALUES ('admin', 'admin', 'initial-memos-secret-123', 'ADMIN', 'ARCHIVED')")
        conn5.commit()
        conn5.close()
        fx5.set_owner(db5, 'memos', 'memos')
        r5 = fx5.run('install')
        self.assertNotEqual(r5.returncode, 0)
        self.assertFalse((fx5.root / 'install/.memos.lock').exists())

    def test_staging_failure_on_fresh_install_leaves_no_user_or_dirs(self):
        # 1. Pending backup blocks stage_app_archive before trap replacement
        fx1 = MemosFixture()
        self.addCleanup(fx1.close)
        stale_bk = fx1.root / 'opt/memos.af-backup.123456'
        stale_bk.mkdir(parents=True, exist_ok=True)
        (stale_bk / '.af-archive-owner').write_text('af-memos\n')
        (stale_bk / '.af-archive-pending').touch()
        r1 = fx1.run('install')
        self.assertNotEqual(r1.returncode, 0)
        self.assertFalse((fx1.root / 'users/memos').exists())
        self.assertFalse((fx1.root / 'etc/memos').exists())
        self.assertFalse((fx1.root / 'var/lib/memos').exists())
        self.assertFalse((fx1.root / 'opt/memos').exists())

        # 2. Mid-stage failure AFTER stage_app_archive replaces EXIT trap (systemctl stop fails)
        fx2 = MemosFixture()
        self.addCleanup(fx2.close)
        (fx2.root / 'systemd-state/af-memos.active').touch()
        r2 = fx2.run('install', TEST_FAILURE='stage_stop')
        self.assertNotEqual(r2.returncode, 0)
        self.assertFalse((fx2.root / 'users/memos').exists())
        self.assertFalse((fx2.root / 'etc/memos').exists())
        self.assertFalse((fx2.root / 'var/lib/memos').exists())
        self.assertFalse((fx2.root / 'opt/memos').exists())

    def test_reconcile_env_last_wins_instance_url_preserves_operator_override(self):
        self.assertEqual(self.fx.run('install', TEST_BASE_DOMAIN='first.example.test').returncode, 0)
        env_cfg = self.fx.root / 'etc/memos/memos.env'
        # Operator appends a second MEMOS_INSTANCE_URL= override (systemd EnvironmentFile is last-wins)
        env_cfg.write_text(env_cfg.read_text() + 'MEMOS_INSTANCE_URL=https://notes.operator.org\n')

        res = self.fx.run('update', TEST_BASE_DOMAIN='second.example.test')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        env_text = env_cfg.read_text()
        self.assertIn('MEMOS_INSTANCE_URL=https://notes.operator.org', env_text)
        self.assertNotIn('https://memos.second.example.test', env_text)

    def test_remover_delete_data_purges_safe_custom_paths_and_warns_unsafe(self):
        # 1. Installer-created custom MEMOS_DATA (with root-owned receipt + memos ownership)
        #    and receipt-recorded custom MEMOS_DSN (+ -wal/-shm/-journal) ARE purged on DELETE_DATA=true.
        fx_safe = MemosFixture()
        self.addCleanup(fx_safe.close)
        custom_data = fx_safe.root / 'srv/memos-custom'
        custom_db_dir = fx_safe.root / 'srv/memos-dbs'
        custom_db = custom_db_dir / 'prod.sqlite'
        env_safe = fx_safe.root / 'etc/memos/memos.env'
        env_safe.parent.mkdir(parents=True, exist_ok=True)
        env_safe.write_text(
            f'MEMOS_DATA={custom_data}\n'
            f'MEMOS_DRIVER=sqlite\n'
            f'MEMOS_DSN=file:{custom_db}\n'
        )
        r_inst = fx_safe.run('install')
        self.assertEqual(r_inst.returncode, 0, r_inst.stdout + r_inst.stderr)
        receipt = fx_safe.root / 'etc/memos/.af-created-data-dir'
        dsn_receipt = fx_safe.root / 'etc/memos/.af-managed-dsn-path'
        self.assertTrue(receipt.is_file())
        self.assertEqual(receipt.stat().st_mode & 0o777, 0o600)
        self.assertEqual(receipt.read_text().strip(), str(custom_data))
        self.assertTrue(dsn_receipt.is_file())
        self.assertEqual(dsn_receipt.read_text().strip(), str(custom_db))

        (custom_data / 'attachment.bin').write_text('data\n')
        for suffix_ext, payload in (('-wal', b'wal'), ('-shm', b'shm'), ('-journal', b'journal')):
            sidecar = Path(str(custom_db) + suffix_ext)
            sidecar.write_bytes(payload)
            fx_safe.set_owner(sidecar, 'memos', 'memos')
        sibling_keep = custom_db_dir / 'unrelated-keep.txt'
        sibling_keep.write_text('keep\n')

        r_safe = fx_safe.run('remove', DELETE_DATA='true')
        self.assertEqual(r_safe.returncode, 0, r_safe.stdout + r_safe.stderr)
        self.assertFalse(custom_data.exists())
        self.assertFalse(custom_db.exists())
        self.assertFalse(Path(str(custom_db) + '-wal').exists())
        self.assertFalse(Path(str(custom_db) + '-shm').exists())
        self.assertFalse(Path(str(custom_db) + '-journal').exists())
        self.assertTrue(sibling_keep.is_file())
        self.assertFalse((fx_safe.root / 'etc/memos').exists())

        # 2. Pre-existing shared dirs (/srv/share, /mnt/storage/share) WITHOUT receipt are NEVER rm -rf'd
        #    and NEVER rmdir'd: only memos-owned Memos files (memos_*.db*, memos-owned assets/) are deleted,
        #    non-memos-owned assets/ and memos_*.db survive with warnings, and leftovers are logged.
        for rel_shared in ('srv/share', 'mnt/storage/share'):
            with self.subTest(shared_dir=rel_shared):
                fx_sh = MemosFixture()
                self.addCleanup(fx_sh.close)
                (fx_sh.root / 'users/memos').touch()
                shared_dir = fx_sh.root / rel_shared
                shared_dir.mkdir(parents=True, exist_ok=True)
                for fn, payload in (
                    ('memos_prod.db', b'db'),
                    ('memos_prod.db-wal', b'wal'),
                    ('memos_prod.db-shm', b'shm'),
                    ('memos_prod.db-journal', b'jrn'),
                ):
                    p = shared_dir / fn
                    p.write_bytes(payload)
                    fx_sh.set_owner(p, 'memos', 'memos')
                (shared_dir / 'memos_root_owned.db').write_bytes(b'root-db')
                fx_sh.set_owner(shared_dir / 'memos_root_owned.db', 'root', 'root')
                (shared_dir / 'assets').mkdir()
                (shared_dir / 'assets/photo.png').write_bytes(b'png')
                fx_sh.set_owner(shared_dir / 'assets', 'memos', 'memos')
                (shared_dir / 'shared-important.txt').write_text('precious\n')
                env_sh = fx_sh.root / 'etc/memos/memos.env'
                env_sh.parent.mkdir(parents=True, exist_ok=True)
                env_sh.write_text(f'MEMOS_DATA={shared_dir}\nMEMOS_DRIVER=sqlite\n')
                r_sh = fx_sh.run('remove', DELETE_DATA='true')
                self.assertEqual(r_sh.returncode, 0, r_sh.stdout + r_sh.stderr)
                self.assertTrue(shared_dir.is_dir())
                self.assertTrue((shared_dir / 'shared-important.txt').is_file())
                self.assertTrue((shared_dir / 'memos_root_owned.db').is_file())
                self.assertFalse((shared_dir / 'memos_prod.db').exists())
                self.assertFalse((shared_dir / 'memos_prod.db-wal').exists())
                self.assertFalse((shared_dir / 'memos_prod.db-shm').exists())
                self.assertFalse((shared_dir / 'memos_prod.db-journal').exists())
                self.assertFalse((shared_dir / 'assets').exists())
                log_sh = (fx_sh.root / 'var/log/aetherflow/remove-memos.log').read_text()
                self.assertIn('shared-important.txt', log_sh)
                self.assertIn('not owned by memos uid', log_sh)

        # 2b. Non-memos-owned assets/ in a shared dir MUST survive, and an empty pre-existing
        #     operator dir without a receipt is NEVER rmdir'd.
        fx_shared_assets = MemosFixture()
        self.addCleanup(fx_shared_assets.close)
        (fx_shared_assets.root / 'users/memos').touch()
        op_shared = fx_shared_assets.root / 'srv/shared-root-assets'
        op_shared.mkdir(parents=True, exist_ok=True)
        (op_shared / 'assets').mkdir()
        (op_shared / 'assets/company-logo.png').write_bytes(b'keep-logo')
        fx_shared_assets.set_owner(op_shared / 'assets', 'root', 'root')
        env_sa = fx_shared_assets.root / 'etc/memos/memos.env'
        env_sa.parent.mkdir(parents=True, exist_ok=True)
        env_sa.write_text(f'MEMOS_DATA={op_shared}\nMEMOS_DRIVER=sqlite\n')
        r_sa = fx_shared_assets.run('remove', DELETE_DATA='true')
        self.assertEqual(r_sa.returncode, 0, r_sa.stdout + r_sa.stderr)
        self.assertTrue((op_shared / 'assets/company-logo.png').is_file())
        log_sa = (fx_shared_assets.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('not owned by memos uid', log_sa)

        fx_empty_pre = MemosFixture()
        self.addCleanup(fx_empty_pre.close)
        (fx_empty_pre.root / 'users/memos').touch()
        pre_empty_dir = fx_empty_pre.root / 'srv/preexisting-empty-opdir'
        pre_empty_dir.mkdir(parents=True, exist_ok=True)
        fx_empty_pre.set_owner(pre_empty_dir, 'memos', 'memos')
        (pre_empty_dir / 'memos_prod.db').write_bytes(b'db')
        fx_empty_pre.set_owner(pre_empty_dir / 'memos_prod.db', 'memos', 'memos')
        env_ep = fx_empty_pre.root / 'etc/memos/memos.env'
        env_ep.parent.mkdir(parents=True, exist_ok=True)
        env_ep.write_text(f'MEMOS_DATA={pre_empty_dir}\nMEMOS_DRIVER=sqlite\n')
        r_ep = fx_empty_pre.run('remove', DELETE_DATA='true')
        self.assertEqual(r_ep.returncode, 0, r_ep.stdout + r_ep.stderr)
        self.assertFalse((pre_empty_dir / 'memos_prod.db').exists())
        self.assertTrue(pre_empty_dir.is_dir(), 'Pre-existing operator dir without receipt must NOT be rmdir-ed')

        # 3. Receipt-matched dir NOT owned by memos (owned by root) is NOT safe_rm_rf'd,
        #    root-owned assets/ survives, memos-owned DB is deleted, and an unrecorded arbitrary DSN file is NEVER unlinked.
        fx_unowned = MemosFixture()
        self.addCleanup(fx_unowned.close)
        (fx_unowned.root / 'users/memos').touch()
        root_dir = fx_unowned.root / 'srv/root-owned-memos'
        root_dir.mkdir(parents=True, exist_ok=True)
        fx_unowned.set_owner(root_dir, 'root', 'root')
        (root_dir / 'keep-me.txt').write_text('keep\n')
        (root_dir / 'memos_prod.db').write_bytes(b'db')
        fx_unowned.set_owner(root_dir / 'memos_prod.db', 'memos', 'memos')
        (root_dir / 'assets').mkdir()
        (root_dir / 'assets/root-asset.txt').write_text('keep-asset\n')
        fx_unowned.set_owner(root_dir / 'assets', 'root', 'root')
        arbitrary_file = fx_unowned.root / 'srv/other/secret.conf'
        arbitrary_file.parent.mkdir(parents=True, exist_ok=True)
        arbitrary_file.write_text('do-not-delete\n')
        env_uo = fx_unowned.root / 'etc/memos/memos.env'
        env_uo.parent.mkdir(parents=True, exist_ok=True)
        env_uo.write_text(f'MEMOS_DATA={root_dir}\nMEMOS_DRIVER=sqlite\nMEMOS_DSN={arbitrary_file}\n')
        rcpt_uo = fx_unowned.root / 'etc/memos/.af-created-data-dir'
        rcpt_uo.write_text(f'{root_dir}\n')
        rcpt_uo.chmod(0o600)
        r_uo = fx_unowned.run('remove', DELETE_DATA='true')
        self.assertEqual(r_uo.returncode, 0, r_uo.stdout + r_uo.stderr)
        self.assertTrue((root_dir / 'keep-me.txt').is_file())
        self.assertTrue((root_dir / 'assets/root-asset.txt').is_file())
        self.assertFalse((root_dir / 'memos_prod.db').exists())
        self.assertTrue(arbitrary_file.is_file())

        # 4. All widened system/shared dirs and leading // bypasses are refused & untouched with warning
        refused_data_paths = [
            ('var_log', 'var/log'),
            ('usr_local', 'usr/local'),
            ('etc_ssl', 'etc/ssl'),
            ('opt_aetherflow', 'opt/AetherFlow'),
            ('var_lib_mysql', 'var/lib/mysql'),
            ('var_lib_memoserv', 'var/lib/memoserv'),
            ('var_www_html', 'var/www/html'),
            ('var_backups', 'var/backups'),
            ('var_opt_memos', 'var/opt/memos'),
            ('var_local_memos', 'var/local/memos'),
            ('var_mail_memos', 'var/mail/memos'),
            ('snap_memos', 'snap/memos'),
            ('mnt_storage', 'mnt/storage'),
        ]
        for label, rel in refused_data_paths:
            with self.subTest(refused_data=label):
                fx_u = MemosFixture()
                self.addCleanup(fx_u.close)
                target = fx_u.root / rel
                target.mkdir(parents=True, exist_ok=True)
                sentinel = target / 'memos_prod.db'
                sentinel.write_bytes(b'precious')
                env_u = fx_u.root / 'etc/memos/memos.env'
                env_u.parent.mkdir(parents=True, exist_ok=True)
                env_u.write_text(f'MEMOS_DATA={target}\nMEMOS_DRIVER=sqlite\n')
                rcpt_u = fx_u.root / 'etc/memos/.af-created-data-dir'
                rcpt_u.write_text(f'{target}\n')
                rcpt_u.chmod(0o600)
                fx_u.set_owner(target, 'memos', 'memos')
                r_u = fx_u.run('remove', DELETE_DATA='true')
                self.assertEqual(r_u.returncode, 0, r_u.stdout + r_u.stderr)
                self.assertTrue(sentinel.is_file(), f'Refused path {label} must stay untouched')
                log_u = (fx_u.root / 'var/log/aetherflow/remove-memos.log').read_text()
                self.assertIn(str(target), log_u)

        # 5. Leading // bypasses in remover using "//" + fixture-root paths, asserting exact warning text
        for label, env_tpl, victim_rel, expected_warn in (
            ('double_slash_etc', 'MEMOS_DATA=/{root}/etc\n', 'etc/victim.txt', "duplicate slashes ('//')"),
            ('double_slash_mnt', 'MEMOS_DATA=/{root}/mnt/storage\n', 'mnt/storage/victim.txt', "duplicate slashes ('//')"),
            ('double_slash_tmp', 'MEMOS_DATA=/{root}/tmp/memos\n', 'tmp/memos/victim.txt', "duplicate slashes ('//')"),
            ('double_slash_safe_dir', 'MEMOS_DATA=/{root}/srv/memos-dbl\n', 'srv/memos-dbl/victim.txt', "duplicate slashes ('//')"),
            ('dsn_double_slash_etc_passwd', 'MEMOS_DSN=/{root}/etc/passwd\n', 'etc/passwd', "duplicate slashes ('//')"),
            ('dsn_file_four_slashes', 'MEMOS_DSN=file:///{root}/etc/passwd\n', 'etc/passwd', "duplicate slashes ('//')"),
            ('dsn_file_localhost_double_slash', 'MEMOS_DSN=file://localhost/{root}/etc/passwd\n', 'etc/passwd', "host authority in file: DSN is not supported"),
        ):
            with self.subTest(remover_bypass=label):
                fx_b = MemosFixture()
                self.addCleanup(fx_b.close)
                victim = fx_b.root / victim_rel
                victim.parent.mkdir(parents=True, exist_ok=True)
                victim.write_text('keep-victim\n')
                fx_b.set_owner(victim.parent, 'memos', 'memos')
                env_b = fx_b.root / 'etc/memos/memos.env'
                env_b.parent.mkdir(parents=True, exist_ok=True)
                env_b.write_text(env_tpl.format(root=fx_b.root))
                r_b = fx_b.run('remove', DELETE_DATA='true')
                self.assertEqual(r_b.returncode, 0, r_b.stdout + r_b.stderr)
                self.assertTrue(victim.is_file())
                log_b = (fx_b.root / 'var/log/aetherflow/remove-memos.log').read_text()
                self.assertIn('Refusing', log_b)
                self.assertIn(expected_warn, log_b)

    def test_tmpfs_data_and_dsn_refused_and_final_restart_needs_setup_rolls_back(self):
        # 1. Existing or nested custom MEMOS_DATA / MEMOS_DSN on tmpfs refused pre-mutation
        for label, rel_env, tmpfs_rel in (
            ('data_on_tmpfs', 'MEMOS_DATA={root}/srv/ephemeral/memos\n', 'srv/ephemeral'),
            ('dsn_on_tmpfs', 'MEMOS_DSN={root}/srv/ephemeral-db/nested/memos_prod.db\n', 'srv/ephemeral-db'),
        ):
            with self.subTest(tmpfs_case=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                tmpfs_dir = fx.root / tmpfs_rel
                tmpfs_dir.mkdir(parents=True, exist_ok=True)
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(rel_env.format(root=fx.root))
                r = fx.run('install', TEST_TMPFS_PATHS=str(tmpfs_dir))
                self.assertNotEqual(r.returncode, 0, f'Expected tmpfs refusal for {label}')
                self.assertIn('tmpfs', (r.stdout + r.stderr).lower())
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)

        # 2. If /api/instance/profile reports needsSetup=true after the FINAL restart, fail closed and roll back
        fx2 = MemosFixture()
        self.addCleanup(fx2.close)
        r2 = fx2.run('install', AF_BIND_ADDRESS='0.0.0.0', TEST_FAILURE='needs_setup_after_final_restart')
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn('needsSetup=true after final restart', r2.stdout + r2.stderr)
        self.assertFalse((fx2.root / 'install/.memos.lock').exists())
        self.assertFalse((fx2.root / 'opt/memos').exists())
        self.assertFalse((fx2.root / 'etc/memos').exists())
        self.assertFalse((fx2.root / 'var/lib/memos').exists())

    def test_nested_custom_dirs_created_with_0755_parents_and_rolled_back_deepest_first(self):
        # 1. Nested custom MEMOS_DATA creates missing intermediates 0755 root:root and leaf 0750 memos:memos
        fx1 = MemosFixture()
        self.addCleanup(fx1.close)
        (fx1.root / 'srv').mkdir(parents=True, exist_ok=True)
        nested = fx1.root / 'srv/deep/nested/memos'
        env1 = fx1.root / 'etc/memos/memos.env'
        env1.parent.mkdir(parents=True, exist_ok=True)
        env1.write_text(f'MEMOS_DATA={nested}\nMEMOS_DRIVER=sqlite\n')

        r1 = fx1.run('install')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual((fx1.root / 'srv/deep').stat().st_mode & 0o777, 0o755)
        self.assertEqual((fx1.root / 'srv/deep/nested').stat().st_mode & 0o777, 0o755)
        self.assertEqual(nested.stat().st_mode & 0o777, 0o750)
        owners1 = fx1.owners()
        self.assertEqual(owners1.get(str(fx1.root / 'srv/deep')), ['root', 'root'])
        self.assertEqual(owners1.get(str(fx1.root / 'srv/deep/nested')), ['root', 'root'])
        self.assertEqual(owners1.get(str(nested)), ['memos', 'memos'])
        self.assertEqual((fx1.root / 'etc/memos/.af-created-data-dir').read_text().strip(), str(nested))

        # 2. Failed install rolls back leaf AND created intermediates deepest-first while keeping pre-existing /srv
        fx2 = MemosFixture()
        self.addCleanup(fx2.close)
        (fx2.root / 'srv').mkdir(parents=True, exist_ok=True)
        rb_nested = fx2.root / 'srv/rb-deep/rb-nested/memos'
        env2 = fx2.root / 'etc/memos/memos.env'
        env2.parent.mkdir(parents=True, exist_ok=True)
        env2.write_text(f'MEMOS_DATA={rb_nested}\nMEMOS_DRIVER=sqlite\n')

        r2 = fx2.run('install', TEST_FAILURE='disable_signup')
        self.assertNotEqual(r2.returncode, 0)
        self.assertFalse(rb_nested.exists())
        self.assertFalse((fx2.root / 'srv/rb-deep/rb-nested').exists())
        self.assertFalse((fx2.root / 'srv/rb-deep').exists())
        self.assertTrue((fx2.root / 'srv').is_dir())

        # 3. Pre-existing 0700 root:root ancestor cannot be traversed by memos -> refused and rolled back
        fx3 = MemosFixture()
        self.addCleanup(fx3.close)
        locked_parent = fx3.root / 'srv/locked-root'
        locked_parent.mkdir(parents=True, exist_ok=True)
        locked_parent.chmod(0o700)
        fx3.set_owner(locked_parent, 'root', 'root')
        child = locked_parent / 'memos'
        env3 = fx3.root / 'etc/memos/memos.env'
        env3.parent.mkdir(parents=True, exist_ok=True)
        env3.write_text(f'MEMOS_DATA={child}\nMEMOS_DRIVER=sqlite\n')

        r3 = fx3.run('install')
        self.assertNotEqual(r3.returncode, 0)
        self.assertIn('not writable', r3.stdout + r3.stderr)
        self.assertFalse(child.exists())

    def test_export_prefixed_env_lines_refused_in_installer_and_ignored_with_warn_in_remover(self):
        # 1. Installer refuses export-prefixed lines pre-mutation with actionable message
        for label, line in (
            ('export_addr', 'export MEMOS_ADDR=0.0.0.0\nMEMOS_PORT=8402\n'),
            ('export_data', 'export MEMOS_DATA=/srv/exported-memos\n'),
        ):
            with self.subTest(export_case=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(line)
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0)
                self.assertIn('export', (r.stdout + r.stderr).lower())
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)

        # 2. Remover warns and ignores export-prefixed lines while completing canonical cleanup
        fx_rm = MemosFixture()
        self.addCleanup(fx_rm.close)
        keep_dir = fx_rm.root / 'srv/exported-keep'
        keep_dir.mkdir(parents=True, exist_ok=True)
        (keep_dir / 'keep.txt').write_text('keep\n')
        env_rm = fx_rm.root / 'etc/memos/memos.env'
        env_rm.parent.mkdir(parents=True, exist_ok=True)
        env_rm.write_text(f'export MEMOS_DATA={keep_dir}\nMEMOS_DRIVER=sqlite\n')
        (fx_rm.root / 'install/.memos.lock').touch()

        r_rm = fx_rm.run('remove', DELETE_DATA='true')
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertTrue((keep_dir / 'keep.txt').is_file())
        self.assertFalse((fx_rm.root / 'etc/memos').exists())
        self.assertFalse((fx_rm.root / 'install/.memos.lock').exists())
        log_rm = (fx_rm.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('export', log_rm)

    def test_wal_mode_ro_query_reads_uncheckpointed_wal_and_legacy_raw_username_fallback(self):
        # 1. WAL-mode DB where legacy admin 'john_doe' exists ONLY in uncheckpointed -wal
        #    and password differs -> API signin fails -> read-only mode=ro SQLite query as
        #    memos reads -wal, checks mapped 'john-doe' then raw 'john_doe', and succeeds!
        fx1 = MemosFixture()
        self.addCleanup(fx1.close)
        db1 = fx1.root / 'var/lib/memos/memos_prod.db'
        db1.parent.mkdir(parents=True, exist_ok=True)
        fx1.set_owner(db1.parent, 'memos', 'memos')
        (fx1.root / 'users/memos').touch()
        conn = sqlite3.connect(db1)
        conn.execute('PRAGMA journal_mode=WAL')
        conn.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
        conn.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
        conn.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
        conn.commit()
        conn.execute('PRAGMA wal_checkpoint(TRUNCATE)')
        conn.execute('PRAGMA wal_autocheckpoint=0')
        conn.execute("INSERT INTO user(username, display_name, password, role, row_status) VALUES ('john_doe', 'John Doe', 'changed-in-ui', 'ADMIN', 'NORMAL')")
        conn.commit()
        # Keep connection open during install so the row stays exclusively in -wal
        try:
            wal1 = Path(str(db1) + '-wal')
            self.assertTrue(wal1.exists() and wal1.stat().st_size > 0)
            fx1.set_owner(db1, 'memos', 'memos')
            fx1.set_owner(wal1, 'memos', 'memos')
            shm1 = Path(str(db1) + '-shm')
            if shm1.exists():
                fx1.set_owner(shm1, 'memos', 'memos')

            r1 = fx1.run('update', MASTER_USER='john_doe', MASTER_PASS='different-pass', AF_KEEP_EXISTING_SECRETS='1')
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            # Confirm read-only python3 query ran as memos and NO cat DB copy or af-memos-dbcheck-* was used
            runuser_cmds = [c['args'] for c in fx1.commands() if c['cmd'] == 'runuser']
            self.assertTrue(any('python3' in a for a in runuser_cmds))
            self.assertFalse(any('cat' in a for a in runuser_cmds))
            var_tmp = fx1.root / 'var/tmp'
            if var_tmp.exists():
                self.assertEqual(list(var_tmp.glob('af-memos-dbcheck-*')), [])
        finally:
            conn.close()

        # 2. Legacy raw username 'john_doe' with matching password verifies directly via GET /api/users/john_doe
        fx2 = MemosFixture()
        self.addCleanup(fx2.close)
        db2 = fx2.root / 'var/lib/memos/memos_prod.db'
        db2.parent.mkdir(parents=True, exist_ok=True)
        fx2.set_owner(db2.parent, 'memos', 'memos')
        c2 = sqlite3.connect(db2)
        c2.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
        c2.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
        c2.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
        c2.execute("INSERT INTO user(username, display_name, password, role, row_status) VALUES ('john_doe', 'John Doe', 'initial-memos-secret-123', 'ADMIN', 'NORMAL')")
        c2.commit()
        c2.close()
        fx2.set_owner(db2, 'memos', 'memos')
        r2 = fx2.run('update', MASTER_USER='john_doe')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertIn(('GET', '/api/users/john_doe'), [(c['method'], c['path']) for c in fx2.api_calls()])

        # 3. Missing both mapped 'john-doe' and raw 'john_doe' -> error message mentions the mapping
        fx3 = MemosFixture()
        self.addCleanup(fx3.close)
        db3 = fx3.root / 'var/lib/memos/memos_prod.db'
        db3.parent.mkdir(parents=True, exist_ok=True)
        fx3.set_owner(db3.parent, 'memos', 'memos')
        c3 = sqlite3.connect(db3)
        c3.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
        c3.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
        c3.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
        c3.execute("INSERT INTO user(username, display_name, password, role, row_status) VALUES ('someone-else', 'Other', 'pw', 'ADMIN', 'NORMAL')")
        c3.commit()
        c3.close()
        fx3.set_owner(db3, 'memos', 'memos')
        r3 = fx3.run('update', MASTER_USER='john_doe')
        self.assertNotEqual(r3.returncode, 0)
        err3 = r3.stdout + r3.stderr
        self.assertIn('john-doe', err3)
        self.assertIn('john_doe', err3)

    def test_remover_mountpoint_custom_data_deletes_only_memos_files_and_completes_purge(self):
        self.assertEqual(self.fx.run('install').returncode, 0)
        mp_dir = self.fx.root / 'srv/mounted-memos'
        mp_dir.mkdir(parents=True, exist_ok=True)
        self.fx.set_owner(mp_dir, 'memos', 'memos')
        for fn, payload in (
            ('memos_prod.db', b'db'),
            ('memos_prod.db-wal', b'wal'),
            ('memos_prod.db-shm', b'shm'),
            ('memos_prod.db-journal', b'jrn'),
        ):
            p = mp_dir / fn
            p.write_bytes(payload)
            self.fx.set_owner(p, 'memos', 'memos')
        (mp_dir / 'memos_root_owned.db').write_bytes(b'root-db')
        self.fx.set_owner(mp_dir / 'memos_root_owned.db', 'root', 'root')
        (mp_dir / 'assets').mkdir()
        (mp_dir / 'assets/a.png').write_bytes(b'img')
        self.fx.set_owner(mp_dir / 'assets', 'memos', 'memos')
        (mp_dir / 'other-mount-file.txt').write_text('keep\n')
        env_p = self.fx.root / 'etc/memos/memos.env'
        env_p.write_text(f'MEMOS_DATA={mp_dir}\nMEMOS_DRIVER=sqlite\n')
        rcpt_mp = self.fx.root / 'etc/memos/.af-created-data-dir'
        rcpt_mp.write_text(f'{mp_dir}\n')
        rcpt_mp.chmod(0o600)

        res = self.fx.run('remove', DELETE_DATA='true', TEST_MOUNTPOINTS=str(mp_dir))
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        # Mount point itself, non-Memos files, and non-memos-owned files stay; memos-owned files removed; canonical cleanup completes
        self.assertTrue(mp_dir.is_dir())
        self.assertTrue((mp_dir / 'other-mount-file.txt').is_file())
        self.assertTrue((mp_dir / 'memos_root_owned.db').is_file())
        self.assertFalse((mp_dir / 'memos_prod.db').exists())
        self.assertFalse((mp_dir / 'memos_prod.db-wal').exists())
        self.assertFalse((mp_dir / 'memos_prod.db-shm').exists())
        self.assertFalse((mp_dir / 'memos_prod.db-journal').exists())
        self.assertFalse((mp_dir / 'assets').exists())
        self.assertFalse((self.fx.root / 'var/lib/memos').exists())
        self.assertFalse((self.fx.root / 'etc/memos').exists())
        self.assertFalse((self.fx.root / 'users/memos').exists())
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())
        log_text = (self.fx.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('mount point', log_text)
        self.assertIn('other-mount-file.txt', log_text)

    def test_version_validation_rejects_underscore_double_dot_and_fail_closed(self):
        for bad_ver in ('26.11.3_1', '26.11.3..1', '26.11.3-rc..1', '26.11.3.'):
            with self.subTest(bad_ver=bad_ver):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                r = fx.run('install', AF_TARGET_VERSION=bad_ver, TEST_VERSION=bad_ver)
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for version {bad_ver}')
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('releases/download', cmds)

    def test_unset_job_scratch_root_uses_private_tmpdir_and_cleans_up(self):
        res = self.fx.run('install', AF_JOB_SCRATCH_ROOT=None)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        var_tmp = self.fx.root / 'var/tmp'
        if var_tmp.exists():
            self.assertEqual(list(var_tmp.glob('af-memos-scratch-*')), [])
            self.assertEqual(list(var_tmp.glob('memos-*')), [])

        # Also clean up private scratch dir when staging fails mid-stage AFTER stage_app_archive replaces EXIT trap
        fx_fail = MemosFixture()
        self.addCleanup(fx_fail.close)
        (fx_fail.root / 'systemd-state/af-memos.active').touch()
        r_fail = fx_fail.run('install', AF_JOB_SCRATCH_ROOT=None, TEST_FAILURE='stage_stop')
        self.assertNotEqual(r_fail.returncode, 0)
        var_tmp_fail = fx_fail.root / 'var/tmp'
        if var_tmp_fail.exists():
            self.assertEqual(list(var_tmp_fail.glob('af-memos-scratch-*')), [])
            self.assertEqual(list(var_tmp_fail.glob('memos-*')), [])

    def test_backup_copy_failure_before_hook_preserves_live_wal_shm_and_receipts(self):
        # Round 5 Item 1: if copying -wal into $AF_ARCHIVE_BACKUP fails (ENOSPC),
        # AF_ARCHIVE_ROLLBACK_HOOK must NOT be armed yet and live -wal/-shm/memos.env/receipts
        # must remain completely intact.
        custom_data = self.fx.root / 'srv/r5-data'
        custom_db_dir = self.fx.root / 'srv/r5-dbs'
        custom_db = custom_db_dir / 'live.sqlite'
        env_p = self.fx.root / 'etc/memos/memos.env'
        env_p.parent.mkdir(parents=True, exist_ok=True)
        env_p.write_text(f'MEMOS_DATA={custom_data}\nMEMOS_DRIVER=sqlite\nMEMOS_DSN={custom_db}\n')

        r_inst = self.fx.run('install', TEST_VERSION='26.11.2')
        self.assertEqual(r_inst.returncode, 0, r_inst.stdout + r_inst.stderr)

        wal_p = Path(str(custom_db) + '-wal')
        shm_p = Path(str(custom_db) + '-shm')
        wal_p.write_bytes(b'committed-wal-data-v1')
        shm_p.write_bytes(b'committed-shm-data-v1')
        self.fx.set_owner(wal_p, 'memos', 'memos')
        self.fx.set_owner(shm_p, 'memos', 'memos')
        data_rcpt = self.fx.root / 'etc/memos/.af-created-data-dir'
        dsn_rcpt = self.fx.root / 'etc/memos/.af-managed-dsn-path'
        parents_rcpt = self.fx.root / 'etc/memos/.af-created-parent-dirs'
        old_env = env_p.read_text()
        old_data_rcpt = data_rcpt.read_text()
        old_dsn_rcpt = dsn_rcpt.read_text()
        old_parents_rcpt = parents_rcpt.read_text()

        r_fail = self.fx.run('update', TEST_VERSION='26.11.3', TEST_FAIL_CP_MATCH='db-wal')
        self.assertNotEqual(r_fail.returncode, 0)
        self.assertEqual(wal_p.read_bytes(), b'committed-wal-data-v1')
        self.assertEqual(shm_p.read_bytes(), b'committed-shm-data-v1')
        self.assertEqual(env_p.read_text(), old_env)
        self.assertEqual(data_rcpt.read_text(), old_data_rcpt)
        self.assertEqual(dsn_rcpt.read_text(), old_dsn_rcpt)
        self.assertEqual(parents_rcpt.read_text(), old_parents_rcpt)
        self.assertEqual((self.fx.root / 'opt/memos/.af-version').read_text().strip(), '26.11.2')
        self.assertTrue((self.fx.root / 'systemd-state/af-memos.active').exists())

    def test_dsn_query_fragment_and_uppercase_file_scheme_refused_in_installer_and_remover(self):
        # Round 5 Item 3: refuse '?' and '#' in MEMOS_DSN and require exact lowercase 'file:' prefix.
        cases = (
            ('file_query', 'MEMOS_DSN=file:{root}/srv/dsn-q/memos_prod.db?cache=shared\n'),
            ('file_query_fragment_bypass', 'MEMOS_DSN=file:{root}/srv/dsn-q/memos_prod.db?mode=memory#1\n'),
            ('file_fragment', 'MEMOS_DSN=file:{root}/srv/dsn-q/memos_prod.db#frag\n'),
            ('plain_fragment', 'MEMOS_DSN={root}/srv/dsn-q/memos_prod.db#frag\n'),
            ('plain_query', 'MEMOS_DSN={root}/srv/dsn-q/memos_prod.db?cache=shared\n'),
            ('uppercase_FILE', 'MEMOS_DSN=FILE:{root}/srv/dsn-q/memos_prod.db\n'),
            ('mixedcase_File', 'MEMOS_DSN=File:///{root_rel}/srv/dsn-q/memos_prod.db\n'),
            ('pct_encoded_hash', 'MEMOS_DSN=file:{root}/srv/dsn-q/memos_prod.db%23frag\n'),
            ('pct_encoded_query', 'MEMOS_DSN=file:{root}/srv/dsn-q/memos_prod.db%3fcache=shared\n'),
        )
        for label, tpl in cases:
            with self.subTest(installer_dsn=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(tpl.format(root=fx.root, root_rel=str(fx.root).lstrip('/')))
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected installer refusal for {label}')
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)

            with self.subTest(remover_dsn=label):
                fx_r = MemosFixture()
                self.addCleanup(fx_r.close)
                target_db = fx_r.root / 'srv/dsn-q/memos_prod.db'
                target_db.parent.mkdir(parents=True, exist_ok=True)
                target_db.write_bytes(b'keep-db')
                env_r = fx_r.root / 'etc/memos/memos.env'
                env_r.parent.mkdir(parents=True, exist_ok=True)
                env_r.write_text(tpl.format(root=fx_r.root, root_rel=str(fx_r.root).lstrip('/')))
                r_rm = fx_r.run('remove', DELETE_DATA='true')
                self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
                self.assertTrue(target_db.is_file(), f'Remover must not purge {label}')
                log_r = (fx_r.root / 'var/log/aetherflow/remove-memos.log').read_text()
                self.assertIn('Refusing', log_r)

    def test_nested_dsn_parent_and_data_dir_ordering_rollback_and_purge(self):
        # Round 5 Item 4 & Item 9f: MEMOS_DSN=/srv/m/memos.db + MEMOS_DATA=/srv/m/data with /srv/m missing
        (self.fx.root / 'srv').mkdir(parents=True, exist_ok=True)
        m_dir = self.fx.root / 'srv/m'
        m_data = m_dir / 'data'
        m_db = m_dir / 'memos.db'
        env_p = self.fx.root / 'etc/memos/memos.env'
        env_p.parent.mkdir(parents=True, exist_ok=True)
        env_p.write_text(f'MEMOS_DATA={m_data}\nMEMOS_DRIVER=sqlite\nMEMOS_DSN={m_db}\n')

        r_ok = self.fx.run('install')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertTrue(m_dir.is_dir())
        self.assertTrue(m_data.is_dir())
        owners = self.fx.owners()
        self.assertEqual(owners.get(str(m_dir)), ['memos', 'memos'])
        self.assertEqual(owners.get(str(m_data)), ['memos', 'memos'])
        self.assertEqual(m_dir.stat().st_mode & 0o777, 0o750)
        self.assertEqual(m_data.stat().st_mode & 0o777, 0o750)
        self.assertEqual((self.fx.root / 'etc/memos/.af-created-data-dir').read_text().strip(), str(m_data))
        self.assertIn(str(m_dir), (self.fx.root / 'etc/memos/.af-created-parent-dirs').read_text().splitlines())

        # DELETE_DATA=true purges DB, data dir, and rmdirs the now-empty recorded parent /srv/m
        r_rm = self.fx.run('remove', DELETE_DATA='true')
        self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
        self.assertFalse(m_db.exists())
        self.assertFalse(m_data.exists())
        self.assertFalse(m_dir.exists())
        self.assertTrue((self.fx.root / 'srv').is_dir())

        # Rollback on failure removes BOTH /srv/m/data and /srv/m while preserving /srv
        fx_rb = MemosFixture()
        self.addCleanup(fx_rb.close)
        (fx_rb.root / 'srv').mkdir(parents=True, exist_ok=True)
        rb_m = fx_rb.root / 'srv/m'
        rb_data = rb_m / 'data'
        rb_db = rb_m / 'memos.db'
        env_rb = fx_rb.root / 'etc/memos/memos.env'
        env_rb.parent.mkdir(parents=True, exist_ok=True)
        env_rb.write_text(f'MEMOS_DATA={rb_data}\nMEMOS_DRIVER=sqlite\nMEMOS_DSN={rb_db}\n')
        r_rb = fx_rb.run('install', TEST_FAILURE='disable_signup')
        self.assertNotEqual(r_rb.returncode, 0)
        self.assertFalse(rb_data.exists())
        self.assertFalse(rb_m.exists())
        self.assertTrue((fx_rb.root / 'srv').is_dir())

        # Reverse nesting: MEMOS_DATA=/srv/m2, MEMOS_DSN=/srv/m2/db/memos.db, /srv/m2 missing
        fx_rev = MemosFixture()
        self.addCleanup(fx_rev.close)
        (fx_rev.root / 'srv').mkdir(parents=True, exist_ok=True)
        rev_data = fx_rev.root / 'srv/m2'
        rev_db_dir = rev_data / 'db'
        env_rev = fx_rev.root / 'etc/memos/memos.env'
        env_rev.parent.mkdir(parents=True, exist_ok=True)
        env_rev.write_text(f'MEMOS_DATA={rev_data}\nMEMOS_DRIVER=sqlite\nMEMOS_DSN={rev_db_dir / "memos.db"}\n')
        r_rev = fx_rev.run('install')
        self.assertEqual(r_rev.returncode, 0, r_rev.stdout + r_rev.stderr)
        owners_rev = fx_rev.owners()
        self.assertEqual(owners_rev.get(str(rev_data)), ['memos', 'memos'])
        self.assertEqual(owners_rev.get(str(rev_db_dir)), ['memos', 'memos'])

    def test_env_line_continuations_and_unbalanced_quotes_refused_or_ignored(self):
        # Round 5 Item 5: installer refuses pre-mutation; remover warns & ignores while completing cleanup
        bad_env_cases = (
            ('trailing_backslash', 'MEMOS_LOG_LEVEL=debug\\\nMEMOS_DATA={root}/srv/cont-keep\n'),
            ('three_backslashes', 'MEMOS_LOG_LEVEL=debug\\\\\\\nMEMOS_DATA={root}/srv/cont-keep\n'),
            ('unbalanced_double_quote', 'MEMOS_LOG_LEVEL="debug\n'),
            ('unbalanced_single_quote', "MEMOS_LOG_LEVEL='debug\n"),
            ('escaped_closing_quote', 'MEMOS_LOG_LEVEL="debug\\"\n'),
            ('multiline_double_quote', 'MEMOS_LOG_LEVEL="debug\nMEMOS_DATA={root}/srv/cont-keep\n"\n'),
            ('multiline_single_quote', "MEMOS_LOG_LEVEL='debug\nMEMOS_DATA={root}/srv/cont-keep\n'\n"),
            ('closing_quote_continuation', 'MEMOS_LOG_LEVEL="debug"\\\nMEMOS_DATA={root}/srv/cont-keep\n'),
            ('comment_continuation', '# comment \\\nMEMOS_DATA={root}/srv/cont-keep\n'),
            ('unbalanced_data_quote', 'MEMOS_DATA="{root}/srv/cont-keep\n'),
        )
        for label, tpl in bad_env_cases:
            with self.subTest(installer_env=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(tpl.format(root=fx.root))
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected installer refusal for {label}')
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)

            with self.subTest(remover_env=label):
                fx_r = MemosFixture()
                self.addCleanup(fx_r.close)
                keep_dir = fx_r.root / 'srv/cont-keep'
                keep_dir.mkdir(parents=True, exist_ok=True)
                (keep_dir / 'precious.txt').write_text('keep\n')
                (fx_r.root / 'users/memos').touch()
                fx_r.set_owner(keep_dir, 'memos', 'memos')
                env_r = fx_r.root / 'etc/memos/memos.env'
                env_r.parent.mkdir(parents=True, exist_ok=True)
                env_r.write_text(tpl.format(root=fx_r.root))
                rcpt = fx_r.root / 'etc/memos/.af-created-data-dir'
                rcpt.write_text(f'{keep_dir}\n')
                rcpt.chmod(0o600)
                (fx_r.root / 'install/.memos.lock').touch()
                r_rm = fx_r.run('remove', DELETE_DATA='true')
                self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
                self.assertTrue((keep_dir / 'precious.txt').is_file())
                self.assertFalse((fx_r.root / 'etc/memos').exists())
                self.assertFalse((fx_r.root / 'install/.memos.lock').exists())
                log_r = (fx_r.root / 'var/log/aetherflow/remove-memos.log').read_text()
                self.assertIn('Refusing line', log_r)

    def test_remover_canonical_var_lib_memos_mountpoint_completes_purge(self):
        # Round 5 Item 6: canonical /var/lib/memos as a mount point warns, deletes only memos-owned
        # Memos files inside, and completes /etc/memos, user, and lock cleanup without aborting.
        self.assertEqual(self.fx.run('install').returncode, 0)
        var_dir = self.fx.root / 'var/lib/memos'
        for fn, payload in (
            ('memos_prod.db-wal', b'wal'),
            ('memos_prod.db-shm', b'shm'),
        ):
            p = var_dir / fn
            p.write_bytes(payload)
            self.fx.set_owner(p, 'memos', 'memos')
        (var_dir / 'assets').mkdir()
        (var_dir / 'assets/upload.png').write_bytes(b'img')
        self.fx.set_owner(var_dir / 'assets', 'memos', 'memos')
        (var_dir / 'memos_root_owned.db').write_bytes(b'root-db')
        self.fx.set_owner(var_dir / 'memos_root_owned.db', 'root', 'root')
        (var_dir / 'mount-sentinel.txt').write_text('keep\n')

        res = self.fx.run('remove', DELETE_DATA='true', TEST_MOUNTPOINTS=str(var_dir))
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue(var_dir.is_dir())
        self.assertTrue((var_dir / 'mount-sentinel.txt').is_file())
        self.assertTrue((var_dir / 'memos_root_owned.db').is_file())
        self.assertFalse((var_dir / 'memos_prod.db').exists())
        self.assertFalse((var_dir / 'memos_prod.db-wal').exists())
        self.assertFalse((var_dir / 'memos_prod.db-shm').exists())
        self.assertFalse((var_dir / 'assets').exists())
        self.assertFalse((self.fx.root / 'etc/memos').exists())
        self.assertFalse((self.fx.root / 'users/memos').exists())
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())
        log_text = (self.fx.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('mount point', log_text)
        self.assertIn('mount-sentinel.txt', log_text)

    def test_remover_ignores_group_writable_hardlinked_symlinked_or_nonroot_receipts(self):
        # Round 5 Item 8: receipts read with O_NOFOLLOW requiring st_uid==0, st_nlink==1, (st_mode & 0o022)==0, regular file.
        for mode_case in ('group_writable', 'world_writable', 'hardlinked', 'symlinked', 'nonroot_owner'):
            with self.subTest(receipt_case=mode_case):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                (fx.root / 'users/memos').touch()
                custom_data = fx.root / 'srv/rcpt-test-data'
                custom_data.mkdir(parents=True, exist_ok=True)
                fx.set_owner(custom_data, 'memos', 'memos')
                (custom_data / 'keep-non-memos.txt').write_text('keep\n')
                arb_dsn = fx.root / 'srv/rcpt-test-dsn/custom.sqlite'
                arb_dsn.parent.mkdir(parents=True, exist_ok=True)
                arb_dsn.write_bytes(b'keep-dsn')
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(f'MEMOS_DATA={custom_data}\nMEMOS_DRIVER=sqlite\nMEMOS_DSN={arb_dsn}\n')

                data_rcpt = fx.root / 'etc/memos/.af-created-data-dir'
                dsn_rcpt = fx.root / 'etc/memos/.af-managed-dsn-path'
                if mode_case == 'symlinked':
                    target_a = fx.root / 'tmp/fake-data-rcpt'
                    target_b = fx.root / 'tmp/fake-dsn-rcpt'
                    target_a.write_text(f'{custom_data}\n')
                    target_b.write_text(f'{arb_dsn}\n')
                    data_rcpt.symlink_to(target_a)
                    dsn_rcpt.symlink_to(target_b)
                else:
                    data_rcpt.write_text(f'{custom_data}\n')
                    dsn_rcpt.write_text(f'{arb_dsn}\n')
                    data_rcpt.chmod(0o600)
                    dsn_rcpt.chmod(0o600)
                    if mode_case == 'group_writable':
                        data_rcpt.chmod(0o660)
                        dsn_rcpt.chmod(0o620)
                    elif mode_case == 'world_writable':
                        data_rcpt.chmod(0o602)
                        dsn_rcpt.chmod(0o606)
                    elif mode_case == 'hardlinked':
                        os.link(data_rcpt, fx.root / 'tmp/hl-data-rcpt')
                        os.link(dsn_rcpt, fx.root / 'tmp/hl-dsn-rcpt')
                    elif mode_case == 'nonroot_owner':
                        fx.set_owner(data_rcpt, 'memos', 'memos')
                        fx.set_owner(dsn_rcpt, 'memos', 'memos')

                res = fx.run('remove', DELETE_DATA='true')
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertTrue((custom_data / 'keep-non-memos.txt').is_file(), f'{mode_case} receipt must not trigger full dir purge')
                self.assertTrue(arb_dsn.is_file(), f'{mode_case} receipt must not trigger arbitrary DSN unlink')
                log_text = (fx.root / 'var/log/aetherflow/remove-memos.log').read_text()
                self.assertIn('Ignoring', log_text)

    def test_round5_nits_ephemeral_match_state_normal_driver_demo_canonical(self):
        # Round 5 Item 9a: memos_check_not_ephemeral_fs prints the filesystem that actually matched ('ramfs' from findmnt)
        fx_fs = MemosFixture()
        self.addCleanup(fx_fs.close)
        ramfs_dir = fx_fs.root / 'srv/ramfs-parent'
        ramfs_dir.mkdir(parents=True, exist_ok=True)
        env_fs = fx_fs.root / 'etc/memos/memos.env'
        env_fs.parent.mkdir(parents=True, exist_ok=True)
        env_fs.write_text(f'MEMOS_DATA={ramfs_dir}/memos\n')
        r_fs = fx_fs.run('install', TEST_FINDMNT_RAMFS_PATHS=str(ramfs_dir))
        self.assertNotEqual(r_fs.returncode, 0)
        self.assertIn("'ramfs'", r_fs.stdout + r_fs.stderr)

        # Round 5 Item 9b: GET /api/users/{name} requires state == "NORMAL" whenever "state" is present
        for bad_state in ('', 'STATE_UNSPECIFIED', 'ARCHIVED'):
            with self.subTest(bad_user_state=bad_state):
                fx_st = MemosFixture()
                self.addCleanup(fx_st.close)
                self.assertEqual(fx_st.run('install').returncode, 0)
                r_st = fx_st.run('update', TEST_GET_USER_STATE=bad_state)
                self.assertNotEqual(r_st.returncode, 0, f'Expected failure when state={bad_state!r}')

        # Round 5 Item 9d: MEMOS_DRIVER and MEMOS_DEMO are not lower-cased (match upstream switch / strconv.ParseBool)
        for label, body in (
            ('uppercase_driver', 'MEMOS_DRIVER=SQLITE\n'),
            ('mixed_driver', 'MEMOS_DRIVER=Sqlite\n'),
            ('mixed_demo_TrUe', 'MEMOS_DEMO=TrUe\n'),
            ('mixed_demo_FaLsE', 'MEMOS_DEMO=FaLsE\n'),
        ):
            with self.subTest(non_canonical=label):
                fx_nc = MemosFixture()
                self.addCleanup(fx_nc.close)
                env_nc = fx_nc.root / 'etc/memos/memos.env'
                env_nc.parent.mkdir(parents=True, exist_ok=True)
                env_nc.write_text(body)
                r_nc = fx_nc.run('update')
                self.assertNotEqual(r_nc.returncode, 0, f'Expected refusal for {label}')

        # Valid Go strconv.ParseBool value MEMOS_DEMO=True and /var/lib/memos-alt path succeed
        fx_ok = MemosFixture()
        self.addCleanup(fx_ok.close)
        alt_dir = fx_ok.root / 'var/lib/memos-alt'
        env_ok = fx_ok.root / 'etc/memos/memos.env'
        env_ok.parent.mkdir(parents=True, exist_ok=True)
        env_ok.write_text(f'MEMOS_DATA={alt_dir}\nMEMOS_DRIVER=sqlite\nMEMOS_DEMO=True\n')
        r_ok = fx_ok.run('install')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertTrue((alt_dir / 'memos_demo.db').is_file())

    def test_env_parser_systemd_parity_and_execstart_bind_flags(self):
        # Round 6 Item 1: crafted EnvironmentFile payloads that splitlines()/key-skipping
        # diverge on vs systemd env-file.c are refused pre-mutation.
        crafted_cases = (
            ('formfeed_in_comment', '# notes\x0cMEMOS_ADDR=0.0.0.0\nMEMOS_PORT=8402\n'),
            ('nul_byte_before_addr', '#\x00\nMEMOS_ADDR=0.0.0.0\nMEMOS_PORT=8402\n'),
            ('invalid_key_multiline_quote', 'NOTE.X="\nMEMOS_ADDR=0.0.0.0\n"\n'),
            ('hyphen_key_unclosed_quote', 'FOO-BAR="unclosed\n'),
            ('vtab_control', '# notes\x0bMEMOS_ADDR=0.0.0.0\n'),
            ('fs_control', '# notes\x1cMEMOS_ADDR=0.0.0.0\n'),
            ('nel_u0085', '# notes\u0085MEMOS_ADDR=0.0.0.0\n'),
            ('line_sep_u2028', '# notes\u2028MEMOS_ADDR=0.0.0.0\n'),
            ('para_sep_u2029', '# notes\u2029MEMOS_ADDR=0.0.0.0\n'),
            ('non_comment_no_equals', 'JUST_A_BARE_TOKEN\n'),
            ('space_before_equals', 'MEMOS_LOG_LEVEL = debug\n'),
        )
        for label, body in crafted_cases:
            with self.subTest(crafted_env=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(body)
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected pre-mutation refusal for {label}')
                self.assertFalse((fx.root / 'opt/memos').exists())
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)

        # Semicolon comments (systemd COMMENTS="#;") are accepted and ExecStart passes --addr/--port
        fx_semi = MemosFixture()
        self.addCleanup(fx_semi.close)
        env_s = fx_semi.root / 'etc/memos/memos.env'
        env_s.parent.mkdir(parents=True, exist_ok=True)
        env_s.write_text('; semicolon comment\nMEMOS_DRIVER=sqlite\n')
        r_semi = fx_semi.run('install', AF_APP_PORT='8422')
        self.assertEqual(r_semi.returncode, 0, r_semi.stdout + r_semi.stderr)
        unit_text = (fx_semi.root / 'etc/systemd/system/af-memos.service').read_text()
        self.assertIn(f'ExecStart={fx_semi.root}/opt/memos/memos --addr=127.0.0.1 --port=8422', unit_text)

    def test_remover_db_purge_requires_memos_ownership_and_not_mountpoint(self):
        # Round 6 Item 2: root-owned /srv/shared/memos_root_owned.db referenced by MEMOS_DSN
        # (even with a matching .af-managed-dsn-path receipt) survives DELETE_DATA=true.
        fx1 = MemosFixture()
        self.addCleanup(fx1.close)
        (fx1.root / 'users/memos').touch()
        shared_dir = fx1.root / 'srv/shared'
        shared_dir.mkdir(parents=True, exist_ok=True)
        root_db = shared_dir / 'memos_root_owned.db'
        for ext, data in (('', b'root-db'), ('-wal', b'root-wal'), ('-shm', b'root-shm'), ('-journal', b'root-jrn')):
            p = Path(str(root_db) + ext)
            p.write_bytes(data)
            fx1.set_owner(p, 'root', 'root')
        env1 = fx1.root / 'etc/memos/memos.env'
        env1.parent.mkdir(parents=True, exist_ok=True)
        env1.write_text(f'MEMOS_DRIVER=sqlite\nMEMOS_DSN={root_db}\n')
        rcpt1 = fx1.root / 'etc/memos/.af-managed-dsn-path'
        rcpt1.write_text(f'{root_db}\n')
        rcpt1.chmod(0o600)
        (fx1.root / 'install/.memos.lock').touch()

        r1 = fx1.run('remove', DELETE_DATA='true')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        for ext in ('', '-wal', '-shm', '-journal'):
            self.assertTrue(Path(str(root_db) + ext).is_file(), f'Root-owned {ext} file must survive')
        self.assertFalse((fx1.root / 'etc/memos').exists())
        self.assertFalse((fx1.root / 'install/.memos.lock').exists())
        log1 = (fx1.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('not owned by memos uid', log1)

        # Bind-mounted memos-owned MEMOS_DSN file survives with mount-point warning while
        # its non-mount memos-owned -wal sidecar is removed.
        fx2 = MemosFixture()
        self.addCleanup(fx2.close)
        (fx2.root / 'users/memos').touch()
        mnt_dir = fx2.root / 'srv/shared-mnt'
        mnt_dir.mkdir(parents=True, exist_ok=True)
        mnt_db = mnt_dir / 'memos_mounted.db'
        mnt_wal = Path(str(mnt_db) + '-wal')
        mnt_db.write_bytes(b'mounted-db')
        mnt_wal.write_bytes(b'mounted-wal')
        fx2.set_owner(mnt_db, 'memos', 'memos')
        fx2.set_owner(mnt_wal, 'memos', 'memos')
        env2 = fx2.root / 'etc/memos/memos.env'
        env2.parent.mkdir(parents=True, exist_ok=True)
        env2.write_text(f'MEMOS_DRIVER=sqlite\nMEMOS_DSN={mnt_db}\n')
        (fx2.root / 'install/.memos.lock').touch()

        r2 = fx2.run('remove', DELETE_DATA='true', TEST_MOUNTPOINTS=str(mnt_db))
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertTrue(mnt_db.is_file(), 'Mountpoint DB file must survive')
        self.assertFalse(mnt_wal.exists(), 'Non-mount memos-owned -wal sidecar should be purged')
        log2 = (fx2.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('is a mount point', log2)

    def test_memos_data_refuses_query_and_fragment_chars_in_installer_and_remover(self):
        # Round 6 Item 3: '?' and '#' in MEMOS_DATA refused in both installer and remover.
        for label, rel in (
            ('query_vfs_memdb', 'srv/memos?vfs=memdb'),
            ('query_plain', 'srv/memos?foo=1'),
            ('fragment_hash', 'srv/memos#frag'),
        ):
            with self.subTest(installer_data=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                bad_dir = fx.root / rel
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(f'MEMOS_DATA={bad_dir}\nMEMOS_DRIVER=sqlite\n')
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected installer refusal for MEMOS_DATA {label}')
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)

            with self.subTest(remover_data=label):
                fx_r = MemosFixture()
                self.addCleanup(fx_r.close)
                bad_dir = fx_r.root / rel
                bad_dir.mkdir(parents=True, exist_ok=True)
                sentinel = bad_dir / 'memos_prod.db'
                sentinel.write_bytes(b'keep')
                fx_r.set_owner(bad_dir, 'memos', 'memos')
                fx_r.set_owner(sentinel, 'memos', 'memos')
                env_r = fx_r.root / 'etc/memos/memos.env'
                env_r.parent.mkdir(parents=True, exist_ok=True)
                env_r.write_text(f'MEMOS_DATA={bad_dir}\nMEMOS_DRIVER=sqlite\n')
                rcpt = fx_r.root / 'etc/memos/.af-created-data-dir'
                rcpt.write_text(f'{bad_dir}\n')
                rcpt.chmod(0o600)
                r_rm = fx_r.run('remove', DELETE_DATA='true')
                self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
                self.assertTrue(sentinel.is_file(), f'Remover must not purge MEMOS_DATA {label}')
                log_r = (fx_r.root / 'var/log/aetherflow/remove-memos.log').read_text()
                self.assertIn('contains unsafe characters', log_r)

    def test_remover_env_tracks_multiline_quotes_and_does_not_continue_comments(self):
        # Round 6 Item 4a: after an unbalanced quote (valid or invalid key), following lines are
        # swallowed until closing quote and NOT parsed as assignments -> custom dir is retained.
        for label, tpl in (
            ('unclosed_valid_key', 'MEMOS_LOG_LEVEL="unclosed\nMEMOS_DATA={data}\n'),
            ('invalid_key_quote_block', 'NOTE.X="\nMEMOS_DATA={data}\n"\n'),
            ('formfeed_in_comment', '# notes\x0cMEMOS_DATA={data}\n'),
            ('nul_before_data', '#\x00\nMEMOS_DATA={data}\n'),
        ):
            with self.subTest(swallowed=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                (fx.root / 'users/memos').touch()
                keep_dir = fx.root / 'srv/swallowed-data'
                keep_dir.mkdir(parents=True, exist_ok=True)
                (keep_dir / 'keep.txt').write_text('keep\n')
                fx.set_owner(keep_dir, 'memos', 'memos')
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(tpl.format(data=keep_dir))
                rcpt = fx.root / 'etc/memos/.af-created-data-dir'
                rcpt.write_text(f'{keep_dir}\n')
                rcpt.chmod(0o600)
                (fx.root / 'install/.memos.lock').touch()

                r = fx.run('remove', DELETE_DATA='true')
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertTrue((keep_dir / 'keep.txt').is_file(), f'{label} must NOT purge custom dir')
                self.assertFalse((fx.root / 'etc/memos').exists())
                self.assertFalse((fx.root / 'install/.memos.lock').exists())

        # Round 7 Item 2: before systemd v254 (Debian 12 = v252, Ubuntu 22.04 = v249), comments
        # ending in '\' continue onto the next line; remover conservatively ignores the next line
        # on every systemd version and emits a warning (retaining custom data safely).
        for label, comment_line in (
            ('hash_comment_trailing_bs', '# comment ending in backslash \\\n'),
            ('semi_comment_trailing_bs', '; semicolon comment ending in backslash \\\n'),
        ):
            with self.subTest(comment_bs=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                (fx.root / 'users/memos').touch()
                keep_dir = fx.root / 'srv/after-comment-bs'
                keep_dir.mkdir(parents=True, exist_ok=True)
                (keep_dir / 'memos_prod.db').write_bytes(b'db')
                fx.set_owner(keep_dir, 'memos', 'memos')
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(comment_line + f'MEMOS_DATA={keep_dir}\nMEMOS_DRIVER=sqlite\n')
                rcpt = fx.root / 'etc/memos/.af-created-data-dir'
                rcpt.write_text(f'{keep_dir}\n')
                rcpt.chmod(0o600)

                r = fx.run('remove', DELETE_DATA='true')
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertTrue((keep_dir / 'memos_prod.db').is_file(), f'{label} must ignore next line and retain data')
                log_text = (fx.root / 'var/log/aetherflow/remove-memos.log').read_text()
                self.assertIn('comment line ending in backslash', log_text)

    def test_quoted_inner_whitespace_and_whitespace_only_unix_sock_refused(self):
        # Round 6 Item 5: installer refuses quoted inner leading/trailing spaces and whitespace-only MEMOS_UNIX_SOCK.
        for label, body in (
            ('demo_quoted_spaces', 'MEMOS_DEMO=" true "\n'),
            ('driver_quoted_spaces', 'MEMOS_DRIVER=" sqlite "\n'),
            ('dsn_quoted_spaces', 'MEMOS_DSN=" {root}/srv/ws/memos_prod.db "\n'),
            ('data_quoted_spaces', 'MEMOS_DATA=" {root}/srv/ws-data "\n'),
            ('unix_sock_spaces', 'MEMOS_UNIX_SOCK="   "\n'),
            ('unix_sock_tab', 'MEMOS_UNIX_SOCK="\t"\n'),
        ):
            with self.subTest(installer_ws=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(body.format(root=fx.root))
                r = fx.run('update')
                self.assertNotEqual(r.returncode, 0, f'Expected installer refusal for {label}')
                cmds = (fx.root / 'commands.jsonl').read_text() if (fx.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds)
                self.assertNotIn('"curl"', cmds)

        # Remover refuses quoted inner spaces on MEMOS_DRIVER and MEMOS_DSN without stripping
        for label, tpl in (
            ('remover_driver_spaces', 'MEMOS_DRIVER=" sqlite "\nMEMOS_DSN={db}\n'),
            ('remover_dsn_spaces', 'MEMOS_DRIVER=sqlite\nMEMOS_DSN=" {db} "\n'),
        ):
            with self.subTest(remover_ws=label):
                fx_r = MemosFixture()
                self.addCleanup(fx_r.close)
                (fx_r.root / 'users/memos').touch()
                db_p = fx_r.root / 'srv/ws-keep/memos_prod.db'
                db_p.parent.mkdir(parents=True, exist_ok=True)
                db_p.write_bytes(b'keep-db')
                fx_r.set_owner(db_p, 'memos', 'memos')
                env_r = fx_r.root / 'etc/memos/memos.env'
                env_r.parent.mkdir(parents=True, exist_ok=True)
                env_r.write_text(tpl.format(db=db_p))
                r_rm = fx_r.run('remove', DELETE_DATA='true')
                self.assertEqual(r_rm.returncode, 0, r_rm.stdout + r_rm.stderr)
                self.assertTrue(db_p.is_file(), f'{label} must NOT strip and purge DB')
                log_r = (fx_r.root / 'var/log/aetherflow/remove-memos.log').read_text()
                self.assertIn('leading or trailing whitespace', log_r)

    def test_remover_nested_mount_in_var_lib_memos_and_etc_memos_completes_purge(self):
        # Round 6 Item 6: nested mount inside non-mount /var/lib/memos and /etc/memos makes
        # safe_rm_rf (rm --one-file-system) exit 1; remover must catch it, clean Memos files,
        # and complete user and lock cleanup.
        self.assertEqual(self.fx.run('install').returncode, 0)
        var_dir = self.fx.root / 'var/lib/memos'
        etc_dir = self.fx.root / 'etc/memos'
        nested_var_mnt = var_dir / 'nested-mnt'
        nested_var_mnt.mkdir()
        (nested_var_mnt / 'mounted-file.txt').write_text('keep-mount\n')
        for cache_name in ('assets', '.thumbnail_cache', '.motion_cache'):
            d = var_dir / cache_name
            d.mkdir(exist_ok=True)
            (d / 'item.bin').write_bytes(b'cache')
            self.fx.set_owner(d, 'memos', 'memos')
        nested_etc_mnt = etc_dir / 'nested-etc-mnt'
        nested_etc_mnt.mkdir()
        (nested_etc_mnt / 'keep-etc.txt').write_text('keep-etc\n')

        res = self.fx.run(
            'remove',
            DELETE_DATA='true',
            TEST_FAIL_RM_ONEFS_TARGETS=f'{var_dir}:{etc_dir}',
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((nested_var_mnt / 'mounted-file.txt').is_file())
        self.assertTrue((nested_etc_mnt / 'keep-etc.txt').is_file())
        self.assertFalse((var_dir / 'memos_prod.db').exists())
        self.assertFalse((var_dir / 'assets').exists())
        self.assertFalse((var_dir / '.thumbnail_cache').exists())
        self.assertFalse((var_dir / '.motion_cache').exists())
        self.assertFalse((etc_dir / 'memos.env').exists())
        self.assertFalse((self.fx.root / 'users/memos').exists())
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())
        log_text = (self.fx.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('nested mount point', log_text)

    def test_remover_files_only_purge_removes_memos_owned_derived_caches_only(self):
        # Round 6 Item 7: files-only purge removes memos-owned .thumbnail_cache and .motion_cache,
        # skips non-memos-owned / symlinked / mountpoint caches, and leaves external custom storage untouched.
        fx1 = MemosFixture()
        self.addCleanup(fx1.close)
        (fx1.root / 'users/memos').touch()
        shared = fx1.root / 'srv/shared-caches'
        shared.mkdir(parents=True, exist_ok=True)
        for sub in ('assets', '.thumbnail_cache', '.motion_cache'):
            d = shared / sub
            d.mkdir()
            (d / 'entry.dat').write_bytes(b'memos-data')
            fx1.set_owner(d, 'memos', 'memos')
        (shared / 'operator-keep.txt').write_text('keep\n')
        ext_storage = fx1.root / 'srv/custom-filepath-template/2026/photo.png'
        ext_storage.parent.mkdir(parents=True, exist_ok=True)
        ext_storage.write_bytes(b'external')
        env1 = fx1.root / 'etc/memos/memos.env'
        env1.parent.mkdir(parents=True, exist_ok=True)
        env1.write_text(f'MEMOS_DATA={shared}\nMEMOS_DRIVER=sqlite\n')

        r1 = fx1.run('remove', DELETE_DATA='true')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertFalse((shared / 'assets').exists())
        self.assertFalse((shared / '.thumbnail_cache').exists())
        self.assertFalse((shared / '.motion_cache').exists())
        self.assertTrue((shared / 'operator-keep.txt').is_file())
        self.assertTrue(ext_storage.is_file())

        # Root-owned / symlinked / mountpoint derived caches MUST survive with warnings
        fx2 = MemosFixture()
        self.addCleanup(fx2.close)
        (fx2.root / 'users/memos').touch()
        shared2 = fx2.root / 'srv/shared-caches-protected'
        shared2.mkdir(parents=True, exist_ok=True)
        root_thumb = shared2 / '.thumbnail_cache'
        root_thumb.mkdir()
        (root_thumb / 'keep.jpg').write_bytes(b'root-thumb')
        fx2.set_owner(root_thumb, 'root', 'root')
        mnt_motion = shared2 / '.motion_cache'
        mnt_motion.mkdir()
        (mnt_motion / 'keep.mp4').write_bytes(b'mnt-motion')
        fx2.set_owner(mnt_motion, 'memos', 'memos')
        outside_assets = fx2.root / 'srv/outside-assets'
        outside_assets.mkdir(parents=True, exist_ok=True)
        (outside_assets / 'keep.txt').write_text('keep\n')
        (shared2 / 'assets').symlink_to(outside_assets, target_is_directory=True)
        env2 = fx2.root / 'etc/memos/memos.env'
        env2.parent.mkdir(parents=True, exist_ok=True)
        env2.write_text(f'MEMOS_DATA={shared2}\nMEMOS_DRIVER=sqlite\n')

        r2 = fx2.run('remove', DELETE_DATA='true', TEST_MOUNTPOINTS=str(mnt_motion))
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertTrue((root_thumb / 'keep.jpg').is_file())
        self.assertTrue((mnt_motion / 'keep.mp4').is_file())
        self.assertTrue((outside_assets / 'keep.txt').is_file())
        log2 = (fx2.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('not owned by memos uid', log2)
        self.assertIn('is a mount point', log2)
        self.assertIn('is a symlink', log2)

    def test_existing_admin_explicit_api_rejection_on_legacy_username_skips_db_fallback(self):
        # Round 6 Item 8: when candidate 1 ('john-doe') fails signin (rc=1 -> _need_db_fallback=true)
        # and candidate 2 (legacy raw 'john_doe') signs in but GET /api/users/john_doe explicitly
        # rejects it (rc=2, e.g. state='STATE_UNSPECIFIED'), installer MUST fail closed and NOT
        # fall back to the read-only DB check (which would see row_status='NORMAL' and wrongly pass).
        db_p = self.fx.root / 'var/lib/memos/memos_prod.db'
        db_p.parent.mkdir(parents=True, exist_ok=True)
        self.fx.set_owner(db_p.parent, 'memos', 'memos')
        (self.fx.root / 'users/memos').touch()
        conn = sqlite3.connect(db_p)
        conn.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
        conn.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
        conn.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
        conn.execute("INSERT INTO user(username, display_name, password, role, row_status) VALUES ('john_doe', 'John Doe', 'initial-memos-secret-123', 'ADMIN', 'NORMAL')")
        conn.commit()
        conn.close()
        self.fx.set_owner(db_p, 'memos', 'memos')

        res = self.fx.run(
            'update',
            MASTER_USER='john_doe',
            MASTER_PASS='initial-memos-secret-123',
            TEST_GET_USER_STATE='STATE_UNSPECIFIED',
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn('explicitly rejected', res.stdout + res.stderr)
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())
        # Confirm read-only DB fallback (runuser ... python3) was NOT called for admin verification
        runuser_py = [c['args'] for c in self.fx.commands() if c['cmd'] == 'runuser' and 'python3' in c['args']]
        self.assertEqual(runuser_py, [], 'Explicit API rejection (rc=2) must skip DB fallback')

    def test_symlink_ancestors_refused_without_touching_outside_dir(self):
        # Round 7 Item 1: pre-planted <data>/sub -> <outside> for nested missing MEMOS_DATA
        # and for a nested missing MEMOS_DSN parent must be refused with <outside> completely
        # untouched (mode, owner, contents).
        for label, env_key, suffix in (
            ('nested_missing_memos_data', 'MEMOS_DATA', 'nested'),
            ('nested_missing_memos_dsn_parent', 'MEMOS_DSN', 'nested/memos_prod.db'),
        ):
            with self.subTest(case=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                outside = fx.root / 'srv/outside-protected'
                outside.mkdir(parents=True, exist_ok=True)
                outside.chmod(0o750)
                fx.set_owner(outside, 'root', 'root')
                sentinel = outside / 'keep.txt'
                sentinel.write_text('untouched\n')
                base = fx.root / 'srv/memos-base'
                base.mkdir(parents=True, exist_ok=True)
                (base / 'sub').symlink_to(outside, target_is_directory=True)

                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(f'{env_key}={base}/sub/{suffix}\nMEMOS_DRIVER=sqlite\n')

                res = fx.run('install')
                self.assertNotEqual(res.returncode, 0, f'{label} must fail closed')
                self.assertFalse((outside / 'nested').exists(), f'{label} must not create dir inside outside target')
                self.assertEqual(outside.stat().st_mode & 0o777, 0o750)
                self.assertEqual(fx.owners().get(str(outside)), ['root', 'root'])
                self.assertEqual(sentinel.read_text(), 'untouched\n')
                self.assertFalse((fx.root / 'install/.memos.lock').exists())

        # TOCTOU race test: symlink planted during systemctl stop (after preflight validate_config_paths
        # passes) must be caught by post-stage validate_config_paths / dir_fd walker and leave <outside> untouched.
        fx_race = MemosFixture()
        self.addCleanup(fx_race.close)
        self.assertEqual(fx_race.run('install').returncode, 0)
        outside_r = fx_race.root / 'srv/outside-race'
        outside_r.mkdir(parents=True, exist_ok=True)
        outside_r.chmod(0o750)
        fx_race.set_owner(outside_r, 'root', 'root')
        (outside_r / 'keep.txt').write_text('race-untouched\n')
        race_base = fx_race.root / 'srv/race-base'
        race_base.mkdir(parents=True, exist_ok=True)
        env_r = fx_race.root / 'etc/memos/memos.env'
        env_r.write_text(
            f'MEMOS_ADDR=127.0.0.1\nMEMOS_PORT=8402\nMEMOS_DATA={race_base}/sub/nested\nMEMOS_DRIVER=sqlite\n'
        )
        res_race = fx_race.run(
            'update',
            TEST_PLANT_SYMLINK_ON_STOP=f'{race_base}/sub={outside_r}',
        )
        self.assertNotEqual(res_race.returncode, 0)
        self.assertFalse((outside_r / 'nested').exists())
        self.assertEqual(outside_r.stat().st_mode & 0o777, 0o750)
        self.assertEqual(fx_race.owners().get(str(outside_r)), ['root', 'root'])
        self.assertEqual((outside_r / 'keep.txt').read_text(), 'race-untouched\n')

    def test_remover_env_systemd_state_machine_continuations_quotes_and_escapes(self):
        # Round 7 Item 2a: closing quote followed by '\' + newline continues the value -> no DB_PURGE / DATA_PURGE.
        fx_dsn = MemosFixture()
        self.addCleanup(fx_dsn.close)
        (fx_dsn.root / 'users/memos').touch()
        keep_db = fx_dsn.root / 'srv/x/memos_prod.db'
        keep_db.parent.mkdir(parents=True, exist_ok=True)
        keep_db.write_bytes(b'keep-db')
        fx_dsn.set_owner(keep_db, 'memos', 'memos')
        env_d = fx_dsn.root / 'etc/memos/memos.env'
        env_d.parent.mkdir(parents=True, exist_ok=True)
        env_d.write_text(f'NOTE="a\nb"\\\nMEMOS_DSN={keep_db}\n')
        r_dsn = fx_dsn.run('remove', DELETE_DATA='true')
        self.assertEqual(r_dsn.returncode, 0, r_dsn.stdout + r_dsn.stderr)
        self.assertTrue(keep_db.is_file(), 'Closing quote + backslash continuation must swallow MEMOS_DSN (no DB_PURGE)')

        fx_data = MemosFixture()
        self.addCleanup(fx_data.close)
        (fx_data.root / 'users/memos').touch()
        keep_dir = fx_data.root / 'srv/x-data'
        keep_dir.mkdir(parents=True, exist_ok=True)
        (keep_dir / 'keep.txt').write_text('keep\n')
        fx_data.set_owner(keep_dir, 'memos', 'memos')
        env_dt = fx_data.root / 'etc/memos/memos.env'
        env_dt.parent.mkdir(parents=True, exist_ok=True)
        env_dt.write_text(f'NOTE="a\nb"\\\nMEMOS_DATA={keep_dir}\n')
        rcpt_dt = fx_data.root / 'etc/memos/.af-created-data-dir'
        rcpt_dt.write_text(f'{keep_dir}\n')
        rcpt_dt.chmod(0o600)
        r_data = fx_data.run('remove', DELETE_DATA='true')
        self.assertEqual(r_data.returncode, 0, r_data.stdout + r_data.stderr)
        self.assertTrue((keep_dir / 'keep.txt').is_file(), 'Closing quote + backslash continuation must swallow MEMOS_DATA')

        # Round 7 Item 2b: quotes inside an unquoted VALUE are literal, and '\ ' is an escaped space (not continuation),
        # so MEMOS_DATA on the next line IS parsed and purged.
        for label, prefix_line in (
            ('literal_apostrophe_in_unquoted_value', "MEMOS_TITLE=Alice's Notes\n"),
            ('escaped_space_not_continuation', 'MEMOS_TITLE=Notes\\ \n'),
        ):
            with self.subTest(unquoted_case=label):
                fx_u = MemosFixture()
                self.addCleanup(fx_u.close)
                (fx_u.root / 'users/memos').touch()
                purge_dir = fx_u.root / 'srv/parsed-after-unquoted'
                purge_dir.mkdir(parents=True, exist_ok=True)
                (purge_dir / 'memos_prod.db').write_bytes(b'db')
                fx_u.set_owner(purge_dir, 'memos', 'memos')
                env_u = fx_u.root / 'etc/memos/memos.env'
                env_u.parent.mkdir(parents=True, exist_ok=True)
                env_u.write_text(prefix_line + f'MEMOS_DATA={purge_dir}\nMEMOS_DRIVER=sqlite\n')
                rcpt_u = fx_u.root / 'etc/memos/.af-created-data-dir'
                rcpt_u.write_text(f'{purge_dir}\n')
                rcpt_u.chmod(0o600)
                r_u = fx_u.run('remove', DELETE_DATA='true')
                self.assertEqual(r_u.returncode, 0, r_u.stdout + r_u.stderr)
                self.assertFalse(purge_dir.exists(), f'{label} must parse and purge MEMOS_DATA on the next line')

    def test_remover_db_purge_symlinked_wal_does_not_block_real_db(self):
        # Round 7 Item 3: DB_PURGE validates parent dir then each DB/sidecar file individually;
        # a symlinked -wal is warned and skipped alone while the real DB and -shm are still purged.
        fx = MemosFixture()
        self.addCleanup(fx.close)
        (fx.root / 'users/memos').touch()
        db_dir = fx.root / 'srv/db-symlink-wal'
        db_dir.mkdir(parents=True, exist_ok=True)
        real_db = db_dir / 'memos_custom.db'
        real_shm = db_dir / 'memos_custom.db-shm'
        wal_link = db_dir / 'memos_custom.db-wal'
        outside_victim = fx.root / 'srv/outside-victim/keep.dat'
        outside_victim.parent.mkdir(parents=True, exist_ok=True)
        outside_victim.write_bytes(b'do-not-delete')
        real_db.write_bytes(b'real-db')
        real_shm.write_bytes(b'real-shm')
        fx.set_owner(real_db, 'memos', 'memos')
        fx.set_owner(real_shm, 'memos', 'memos')
        wal_link.symlink_to(outside_victim)

        env_p = fx.root / 'etc/memos/memos.env'
        env_p.parent.mkdir(parents=True, exist_ok=True)
        env_p.write_text(f'MEMOS_DRIVER=sqlite\nMEMOS_DSN={real_db}\n')
        (fx.root / 'install/.memos.lock').touch()

        res = fx.run('remove', DELETE_DATA='true')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse(real_db.exists(), 'Real memos-owned DB must still be purged when -wal is a symlink')
        self.assertFalse(real_shm.exists(), 'Real memos-owned -shm must still be purged when -wal is a symlink')
        self.assertTrue(wal_link.is_symlink(), 'Symlinked -wal must be skipped')
        self.assertTrue(outside_victim.is_file(), 'Symlink target must remain untouched')
        log_text = (fx.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('is a symlink', log_text)

    def test_remover_custom_dsn_under_var_lib_memos_purged_on_mountpoint_and_nested_mount(self):
        # Round 7 Item 4: custom MEMOS_DSN under /var/lib/memos/ emits DB_PURGE so it is purged
        # even when /var/lib/memos is a mount point or contains a nested mount.
        for label, extra_env_key in (
            ('var_lib_mountpoint', 'TEST_MOUNTPOINTS'),
            ('var_lib_nested_mount', 'TEST_FAIL_RM_ONEFS_TARGETS'),
        ):
            with self.subTest(case=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                (fx.root / 'users/memos').touch()
                var_dir = fx.root / 'var/lib/memos'
                var_dir.mkdir(parents=True, exist_ok=True)
                fx.set_owner(var_dir, 'memos', 'memos')
                custom_db = var_dir / 'custom.sqlite'
                custom_wal = var_dir / 'custom.sqlite-wal'
                custom_db.write_bytes(b'custom-db')
                custom_wal.write_bytes(b'custom-wal')
                fx.set_owner(custom_db, 'memos', 'memos')
                fx.set_owner(custom_wal, 'memos', 'memos')
                keep_file = var_dir / 'operator-keep.txt'
                keep_file.write_text('keep\n')
                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(f'MEMOS_DRIVER=sqlite\nMEMOS_DSN={custom_db}\n')
                rcpt = fx.root / 'etc/memos/.af-managed-dsn-path'
                rcpt.write_text(f'{custom_db}\n')
                rcpt.chmod(0o600)
                (fx.root / 'install/.memos.lock').touch()

                res = fx.run('remove', DELETE_DATA='true', **{extra_env_key: str(var_dir)})
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertFalse(custom_db.exists(), f'{label}: custom DSN under /var/lib/memos must be purged')
                self.assertFalse(custom_wal.exists(), f'{label}: custom DSN -wal under /var/lib/memos must be purged')
                self.assertTrue(keep_file.is_file(), f'{label}: non-Memos file must survive')
                self.assertFalse((fx.root / 'install/.memos.lock').exists())

    def test_preexisting_untraversable_etc_memos_fails_before_start(self):
        # Round 7 Item 5: pre-existing /etc/memos that 'memos' cannot traverse (e.g. root:root 0700)
        # fails with a clear message before starting af-memos and without altering /etc/memos mode/owner.
        etc_dir = self.fx.root / 'etc/memos'
        etc_dir.mkdir(parents=True, exist_ok=True)
        (etc_dir / 'memos.env').write_text('MEMOS_DRIVER=sqlite\n')
        etc_dir.chmod(0o700)
        self.fx.set_owner(etc_dir, 'root', 'root')

        res = self.fx.run('install')
        self.assertNotEqual(res.returncode, 0)
        combined = res.stdout + res.stderr
        self.assertIn('/etc/memos', combined)
        self.assertIn('not traversable', combined)
        self.assertEqual(etc_dir.stat().st_mode & 0o777, 0o700)
        self.assertEqual(self.fx.owners().get(str(etc_dir)), ['root', 'root'])
        self.assertEqual(self.fx.restarts(), [], 'Service must not be started when /etc/memos is untraversable')
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())

    def test_existing_admin_lookup_transport_and_5xx_return_1_not_explicitly_rejected(self):
        # Round 7 Item 6: curl transport error and HTTP 5xx during GET /api/users/{name} return rc=1
        # (inconclusive -> DB fallback), never claiming "explicitly rejected", while still failing closed
        # when DB does not confirm ADMIN; HTTP 404 still returns rc=2 ("explicitly rejected") and skips DB fallback.
        for label, fail_mode, expected_warn in (
            ('transport_error', 'get_user_transport', 'curl transport error'),
            ('http_500', 'get_user_500', 'server error HTTP 500'),
        ):
            # Case A: user is NOT ADMIN in DB -> must fail closed with DB failure message, NOT "explicitly rejected"
            with self.subTest(fail_closed_case=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                db_p = fx.root / 'var/lib/memos/memos_prod.db'
                db_p.parent.mkdir(parents=True, exist_ok=True)
                fx.set_owner(db_p.parent, 'memos', 'memos')
                (fx.root / 'users/memos').touch()
                conn = sqlite3.connect(db_p)
                conn.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
                conn.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
                conn.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
                conn.execute("INSERT INTO user(username, display_name, password, role, row_status) VALUES ('admin', 'Admin', 'initial-memos-secret-123', 'USER', 'NORMAL')")
                conn.commit()
                conn.close()
                fx.set_owner(db_p, 'memos', 'memos')

                res = fx.run('update', TEST_FAILURE=fail_mode)
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr
                self.assertNotIn('explicitly rejected', combined)
                self.assertIn('was not found with ADMIN role in existing database', combined)
                log_text = (fx.root / 'var/log/aetherflow/install-memos.log').read_text()
                self.assertIn(expected_warn, log_text)
                self.assertFalse((fx.root / 'install/.memos.lock').exists())

            # Case B: user IS ADMIN in DB -> rc=1 logs warning and falls back cleanly to read-only DB verification
            with self.subTest(db_fallback_case=label):
                fx_ok = MemosFixture()
                self.addCleanup(fx_ok.close)
                self.assertEqual(fx_ok.run('install').returncode, 0)
                res_ok = fx_ok.run('update', TEST_FAILURE=fail_mode)
                self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
                log_ok = (fx_ok.root / 'var/log/aetherflow/install-memos.log').read_text()
                self.assertIn(expected_warn, log_ok)

        # Case C: HTTP 404 on GET /api/users/{name} STILL returns rc=2 ("explicitly rejected") and skips DB fallback
        fx_404 = MemosFixture()
        self.addCleanup(fx_404.close)
        self.assertEqual(fx_404.run('install').returncode, 0)
        res_404 = fx_404.run('update', TEST_FAILURE='get_user_404')
        self.assertNotEqual(res_404.returncode, 0)
        self.assertIn('explicitly rejected', res_404.stdout + res_404.stderr)
        runuser_py_404 = [c['args'] for c in fx_404.commands() if c['cmd'] == 'runuser' and 'python3' in c['args']]
        self.assertEqual(runuser_py_404, [], 'HTTP 404 explicit rejection (rc=2) must skip DB fallback')

    def test_stage_app_archive_symlink_race_closed_with_untrusted_euid(self):
        # Round 8 Item 1 (Opus M2): prove stage_app_archive's af_archive_state_paths_nofollow_ok
        # catches a post-stop symlink swap of an ancestor of nested custom MEMOS_DATA under
        # AF_TEST_ARCHIVE_UNTRUSTED_EUID=1 before cp -a copies outside SECRET files into backup.
        race_base = self.fx.root / 'srv/race-base'
        nested_data = race_base / 'sub/nested'
        env_p = self.fx.root / 'etc/memos/memos.env'
        env_p.parent.mkdir(parents=True, exist_ok=True)
        env_p.write_text(
            f'MEMOS_ADDR=127.0.0.1\nMEMOS_PORT=8402\nMEMOS_DATA={nested_data}\nMEMOS_DRIVER=sqlite\n'
        )
        res_init = self.fx.run('install')
        self.assertEqual(res_init.returncode, 0, res_init.stdout + res_init.stderr)
        self.assertTrue((nested_data / 'memos_prod.db').is_file())

        outside = self.fx.root / 'srv/outside-secret'
        (outside / 'nested').mkdir(parents=True, exist_ok=True)
        outside.chmod(0o750)
        self.fx.set_owner(outside, 'root', 'root')
        outside_db = outside / 'nested/memos_prod.db'
        outside_wal = outside / 'nested/memos_prod.db-wal'
        outside_keep = outside / 'keep.txt'
        outside_db.write_bytes(b'SECRET-DB-CONTENT')
        outside_wal.write_bytes(b'SECRET-WAL-CONTENT')
        outside_keep.write_text('outside-untouched\n')

        restarts_before = len(self.fx.restarts())
        res_upd = self.fx.run(
            'update',
            AF_TEST_ARCHIVE_UNTRUSTED_EUID='1',
            TEST_PLANT_SYMLINK_ON_STOP=f'{race_base}/sub={outside}',
        )
        self.assertNotEqual(res_upd.returncode, 0)
        combined = res_upd.stdout + res_upd.stderr
        self.assertIn('untrusted symlinked component', combined)

        # No SECRET file anywhere under /opt/memos.af-backup.* and no .af-archive-pending left
        opt_dir = self.fx.root / 'opt'
        for backup_dir in opt_dir.glob('memos.af-backup.*'):
            self.assertFalse(
                (backup_dir / '.af-archive-pending').exists(),
                f'Pending marker must not be left in {backup_dir}',
            )
            for p in backup_dir.rglob('*'):
                if p.is_file() and not p.is_symlink():
                    self.assertNotIn(
                        b'SECRET',
                        p.read_bytes(),
                        f'Backup file {p} leaked outside SECRET content',
                    )

        # Old service was restarted by rollback and remains active
        self.assertGreater(len(self.fx.restarts()), restarts_before, 'Rollback must restart old af-memos service')
        self.assertTrue((self.fx.root / 'systemd-state/af-memos.active').exists())

        # Outside dir completely unchanged
        self.assertEqual(outside.stat().st_mode & 0o777, 0o750)
        self.assertEqual(self.fx.owners().get(str(outside)), ['root', 'root'])
        self.assertEqual(outside_db.read_bytes(), b'SECRET-DB-CONTENT')
        self.assertEqual(outside_wal.read_bytes(), b'SECRET-WAL-CONTENT')
        self.assertEqual(outside_keep.read_text(), 'outside-untouched\n')

    def test_installer_env_parser_systemd_parity_accepted_and_refused(self):
        # Round 8 Item 2: installer uses systemd env-file.c state machine, accepting values
        # systemd accepts with systemd's resulting values while refusing continuations,
        # multiline/unclosed quotes, export, and invalid keys pre-mutation.
        env_p = self.fx.root / 'etc/memos/memos.env'
        env_p.parent.mkdir(parents=True, exist_ok=True)
        env_p.write_text(
            '# AF_MANAGED_INSTANCE_URL=https://memos.example.test\n'
            'MEMOS_DRIVER=sqlite\n'
            "MEMOS_TITLE=Alice's Notes\n"
            'MEMOS_SUBTITLE=Notes\\ \n'
            'MEMOS_LOG_LEVEL="debug" extra\n'
            'MEMOS_INSTANCE_URL="https://memos."example.test\n'
        )
        # Reconcile with a new base domain: because "https://memos."example.test evaluates
        # to https://memos.example.test (matching AF_MANAGED_INSTANCE_URL), the reconciler
        # proves it decoded systemd's resulting value by updating MEMOS_INSTANCE_URL.
        res = self.fx.run('install', TEST_BASE_DOMAIN='newdomain.test')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        env_text = env_p.read_text()
        self.assertIn("MEMOS_TITLE=Alice's Notes\n", env_text)
        self.assertIn('MEMOS_SUBTITLE=Notes\\ \n', env_text)
        self.assertIn('MEMOS_LOG_LEVEL="debug" extra\n', env_text)
        self.assertIn('MEMOS_INSTANCE_URL=https://memos.newdomain.test\n', env_text)

        # Updating again keeps those accepted operator values intact
        res2 = self.fx.run('update', TEST_BASE_DOMAIN='newdomain.test')
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        env_text2 = env_p.read_text()
        self.assertIn("MEMOS_TITLE=Alice's Notes\n", env_text2)
        self.assertIn('MEMOS_SUBTITLE=Notes\\ \n', env_text2)

        # Prove trailing escaped space actually decodes to a space character: MEMOS_DATA ending in '\ '
        # yields trailing whitespace in the parsed value and is refused pre-mutation.
        fx_sp = MemosFixture()
        self.addCleanup(fx_sp.close)
        env_sp = fx_sp.root / 'etc/memos/memos.env'
        env_sp.parent.mkdir(parents=True, exist_ok=True)
        env_sp.write_text(f'MEMOS_DATA={fx_sp.root}/srv/escaped-space\\ \nMEMOS_DRIVER=sqlite\n')
        r_sp = fx_sp.run('update')
        self.assertNotEqual(r_sp.returncode, 0)
        self.assertIn('whitespace', r_sp.stdout + r_sp.stderr)
        cmds_sp = (fx_sp.root / 'commands.jsonl').read_text() if (fx_sp.root / 'commands.jsonl').exists() else ''
        self.assertNotIn('"apt-get"', cmds_sp)

        # Explicit refusals (fail closed pre-mutation)
        refusal_cases = (
            ('unquoted_continuation', 'MEMOS_TITLE=foo\\\nbar\n'),
            ('post_quote_continuation', 'MEMOS_TITLE="foo"\\\nbar\n'),
            ('double_quoted_continuation', 'MEMOS_TITLE="foo\\\nbar"\n'),
            ('comment_continuation', '# note \\\nMEMOS_DRIVER=sqlite\n'),
            ('eof_backslash', 'MEMOS_TITLE=foo\\'),
            ('multiline_double_quote', 'MEMOS_TITLE="line1\nline2"\n'),
            ('multiline_single_quote', "MEMOS_TITLE='line1\nline2'\n"),
            ('unclosed_double_quote', 'MEMOS_TITLE="unclosed\n'),
            ('unclosed_single_quote', "MEMOS_TITLE='unclosed\n"),
            ('export_prefix', 'export MEMOS_TITLE=foo\n'),
            ('invalid_key_hyphen', 'BAD-KEY=1\n'),
            ('missing_equals', 'BARE_LINE\n'),
        )
        for label, body in refusal_cases:
            with self.subTest(refusal=label):
                fx_bad = MemosFixture()
                self.addCleanup(fx_bad.close)
                ep = fx_bad.root / 'etc/memos/memos.env'
                ep.parent.mkdir(parents=True, exist_ok=True)
                ep.write_text(body)
                rb = fx_bad.run('update')
                self.assertNotEqual(rb.returncode, 0, f'Expected installer refusal for {label}')
                cmds_b = (fx_bad.root / 'commands.jsonl').read_text() if (fx_bad.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds_b)
                self.assertNotIn('"curl"', cmds_b)

    def test_remover_comment_escape_stops_parsing_rest_of_file(self):
        # Round 8 Item 3: after a comment line ending in '\', stop parsing the rest of the file
        # for destructive purposes (warn, retain data), preventing systemd>=254 quote divergence.
        (self.fx.root / 'users/memos').touch()
        keep_dir = self.fx.root / 'srv/memos-old'
        keep_dir.mkdir(parents=True, exist_ok=True)
        (keep_dir / 'memos_prod.db').write_bytes(b'old-db')
        self.fx.set_owner(keep_dir, 'memos', 'memos')
        self.fx.set_owner(keep_dir / 'memos_prod.db', 'memos', 'memos')
        env_p = self.fx.root / 'etc/memos/memos.env'
        env_p.parent.mkdir(parents=True, exist_ok=True)
        env_p.write_text(
            '# note \\\n'
            'NOTE="x\n'
            f'MEMOS_DATA={keep_dir}\n'
            '"\n'
        )
        rcpt = self.fx.root / 'etc/memos/.af-created-data-dir'
        rcpt.write_text(f'{keep_dir}\n')
        rcpt.chmod(0o600)
        (self.fx.root / 'install/.memos.lock').touch()

        res = self.fx.run('remove', DELETE_DATA='true')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((keep_dir / 'memos_prod.db').is_file(), 'No DATA_PURGE allowed after comment ending in backslash')
        self.assertFalse((self.fx.root / 'etc/memos').exists())
        self.assertFalse((self.fx.root / 'install/.memos.lock').exists())
        log_text = (self.fx.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('comment line ending in backslash', log_text)

    def test_remover_comment_escape_ignores_values_set_before_the_comment(self):
        # Lead r8 (audit L1): a MEMOS_DATA set above a comment ending in '\\' can be overridden
        # below it, so the earlier value must not be purged either.
        (self.fx.root / 'users/memos').touch()
        old_dir = self.fx.root / 'srv/memos-before'
        old_dir.mkdir(parents=True, exist_ok=True)
        (old_dir / 'memos_prod.db').write_bytes(b'old-db')
        self.fx.set_owner(old_dir, 'memos', 'memos')
        self.fx.set_owner(old_dir / 'memos_prod.db', 'memos', 'memos')
        env_p = self.fx.root / 'etc/memos/memos.env'
        env_p.parent.mkdir(parents=True, exist_ok=True)
        env_p.write_text(
            f'MEMOS_DATA={old_dir}\n'
            '# note \\\n'
            'NOTE=something\n'
            f'MEMOS_DATA={self.fx.root / "srv/memos-real"}\n'
        )
        rcpt = self.fx.root / 'etc/memos/.af-created-data-dir'
        rcpt.write_text(f'{old_dir}\n')
        rcpt.chmod(0o600)
        (self.fx.root / 'install/.memos.lock').touch()

        res = self.fx.run('remove', DELETE_DATA='true')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((old_dir / 'memos_prod.db').is_file(), 'A value set before the comment must not be purged')
        log_text = (self.fx.root / 'var/log/aetherflow/remove-memos.log').read_text()
        self.assertIn('comment line ending in backslash', log_text)

    def test_remover_custom_memos_data_under_var_lib_memos_purged_on_mountpoint_and_nested_mount(self):
        # Round 8 Item 4: custom MEMOS_DATA under /var/lib/memos/<sub> must be purged with
        # DELETE_DATA=true even when /var/lib/memos is a mount point or has a nested mount.
        for label, extra_env_key in (
            ('var_lib_mountpoint', 'TEST_MOUNTPOINTS'),
            ('var_lib_nested_mount', 'TEST_FAIL_RM_ONEFS_TARGETS'),
        ):
            # Case A: installer-created custom subdir (matching receipt) -> full purge of subdir + custom DSN
            with self.subTest(case=label, mode='with_receipt'):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                (fx.root / 'users/memos').touch()
                var_dir = fx.root / 'var/lib/memos'
                sub_dir = var_dir / 'sub'
                sub_dir.mkdir(parents=True, exist_ok=True)
                fx.set_owner(var_dir, 'memos', 'memos')
                fx.set_owner(sub_dir, 'memos', 'memos')
                sub_db = sub_dir / 'memos_prod.db'
                sub_dsn = sub_dir / 'custom.sqlite'
                sub_db.write_bytes(b'sub-db')
                sub_dsn.write_bytes(b'sub-dsn')
                fx.set_owner(sub_db, 'memos', 'memos')
                fx.set_owner(sub_dsn, 'memos', 'memos')
                keep_root = var_dir / 'operator-keep.txt'
                keep_root.write_text('keep\n')

                env_p = fx.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(f'MEMOS_DATA={sub_dir}\nMEMOS_DRIVER=sqlite\nMEMOS_DSN={sub_dsn}\n')
                rcpt_d = fx.root / 'etc/memos/.af-created-data-dir'
                rcpt_d.write_text(f'{sub_dir}\n')
                rcpt_d.chmod(0o600)
                rcpt_s = fx.root / 'etc/memos/.af-managed-dsn-path'
                rcpt_s.write_text(f'{sub_dsn}\n')
                rcpt_s.chmod(0o600)
                (fx.root / 'install/.memos.lock').touch()

                res = fx.run('remove', DELETE_DATA='true', **{extra_env_key: str(var_dir)})
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertFalse(sub_dir.exists(), f'{label}: receipt-backed /var/lib/memos/sub must be purged')
                self.assertFalse(sub_dsn.exists(), f'{label}: custom DSN under /var/lib/memos/sub must be purged')
                self.assertTrue(keep_root.is_file(), f'{label}: unrelated file in /var/lib/memos must survive')
                self.assertFalse((fx.root / 'install/.memos.lock').exists())

            # Case B: pre-existing subdir without receipt -> memos-owned app files purged, root/non-memos survive
            with self.subTest(case=label, mode='files_only_no_receipt'):
                fx2 = MemosFixture()
                self.addCleanup(fx2.close)
                (fx2.root / 'users/memos').touch()
                var_dir = fx2.root / 'var/lib/memos'
                sub_dir = var_dir / 'shared-sub'
                (sub_dir / 'assets').mkdir(parents=True, exist_ok=True)
                fx2.set_owner(var_dir, 'memos', 'memos')
                fx2.set_owner(sub_dir, 'memos', 'memos')
                fx2.set_owner(sub_dir / 'assets', 'memos', 'memos')
                (sub_dir / 'assets/img.png').write_bytes(b'png')
                memos_db = sub_dir / 'memos_prod.db'
                memos_db.write_bytes(b'db')
                fx2.set_owner(memos_db, 'memos', 'memos')
                root_db = sub_dir / 'memos_root.db'
                root_db.write_bytes(b'root-db')
                fx2.set_owner(root_db, 'root', 'root')
                op_file = sub_dir / 'operator.txt'
                op_file.write_text('keep\n')

                env_p = fx2.root / 'etc/memos/memos.env'
                env_p.parent.mkdir(parents=True, exist_ok=True)
                env_p.write_text(f'MEMOS_DATA={sub_dir}\nMEMOS_DRIVER=sqlite\n')
                (fx2.root / 'install/.memos.lock').touch()

                res2 = fx2.run('remove', DELETE_DATA='true', **{extra_env_key: str(var_dir)})
                self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
                self.assertFalse(memos_db.exists(), f'{label}: memos-owned DB in /var/lib/memos/shared-sub must be purged')
                self.assertFalse((sub_dir / 'assets').exists(), f'{label}: memos-owned assets in /var/lib/memos/shared-sub must be purged')
                self.assertTrue(root_db.is_file(), f'{label}: root-owned DB must survive ownership check')
                self.assertTrue(op_file.is_file(), f'{label}: non-Memos file must survive')

    def test_round8_nits_http_408_429_transient_and_exported_release_json_safe(self):
        # Round 8 Item 5 N5: HTTP 429 and 408 on GET /api/users/{name} are transient (rc=1 -> DB fallback),
        # never claiming "explicitly rejected", while still failing closed if DB does not confirm ADMIN.
        for label, fail_mode, expected_warn in (
            ('http_429', 'get_user_429', 'transient HTTP 429'),
            ('http_408', 'get_user_408', 'transient HTTP 408'),
        ):
            with self.subTest(fail_closed=label):
                fx = MemosFixture()
                self.addCleanup(fx.close)
                db_p = fx.root / 'var/lib/memos/memos_prod.db'
                db_p.parent.mkdir(parents=True, exist_ok=True)
                fx.set_owner(db_p.parent, 'memos', 'memos')
                (fx.root / 'users/memos').touch()
                conn = sqlite3.connect(db_p)
                conn.execute("CREATE TABLE user (username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password TEXT NOT NULL, role TEXT NOT NULL, row_status TEXT NOT NULL DEFAULT 'NORMAL')")
                conn.execute('CREATE TABLE instance_setting (name TEXT PRIMARY KEY, value TEXT NOT NULL)')
                conn.execute('CREATE TABLE refresh_token (token TEXT PRIMARY KEY, username TEXT NOT NULL)')
                conn.execute("INSERT INTO user(username, display_name, password, role, row_status) VALUES ('admin', 'Admin', 'initial-memos-secret-123', 'USER', 'NORMAL')")
                conn.commit()
                conn.close()
                fx.set_owner(db_p, 'memos', 'memos')

                res = fx.run('update', TEST_FAILURE=fail_mode)
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr
                self.assertNotIn('explicitly rejected', combined)
                self.assertIn('was not found with ADMIN role in existing database', combined)
                log_text = (fx.root / 'var/log/aetherflow/install-memos.log').read_text()
                self.assertIn(expected_warn, log_text)

            with self.subTest(db_fallback_ok=label):
                fx_ok = MemosFixture()
                self.addCleanup(fx_ok.close)
                self.assertEqual(fx_ok.run('install').returncode, 0)
                res_ok = fx_ok.run('update', TEST_FAILURE=fail_mode)
                self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
                log_ok = (fx_ok.root / 'var/log/aetherflow/install-memos.log').read_text()
                self.assertIn(expected_warn, log_ok)

        # Round 8 Item 5 N3: pre-exported RELEASE_JSON in caller environment is unexported (declare +x)
        # so >140 KiB release JSON never causes E2BIG in child processes.
        fx_env = MemosFixture()
        self.addCleanup(fx_env.close)
        r_env = fx_env.run(
            'install',
            RELEASE_JSON='{"stale": true}',
            TEST_RELEASE_JSON_PADDING_KB='160',
        )
        self.assertEqual(r_env.returncode, 0, r_env.stdout + r_env.stderr)
        self.assertEqual((fx_env.root / 'opt/memos/.af-version').read_text().strip(), '26.11.3')

    def test_update_channels_stable_and_nightly(self):
        # Round 8 Item 6: Stable vs Nightly update channels with mocked GitHub API.
        def write_releases(fx, specs):
            p = fx.root / 'mock-releases.json'
            p.write_text(json.dumps(specs))
            return str(p)

        # 1. Stable ignores prereleases; Nightly picks a newer RC
        fx1 = MemosFixture()
        self.addCleanup(fx1.close)
        fx1.build_release('26.12.0-rc.1', arch='linux_amd64', wrapped=False)
        fx1.build_release('26.12.0-rc.2', arch='linux_amd64', wrapped=False)
        rel_file_1 = write_releases(fx1, [
            {'tag_name': '26.12.0-rc.1', 'prerelease': True, 'published_at': '2026-12-20T12:00:00Z'},
            {'tag_name': '26.11.3', 'prerelease': False, 'published_at': '2026-12-19T12:00:00Z'},
        ])
        r_stable = fx1.run('install', AF_UPDATE_CHANNEL='stable', TEST_RELEASES_JSON_FILE=rel_file_1)
        self.assertEqual(r_stable.returncode, 0, r_stable.stdout + r_stable.stderr)
        self.assertEqual((fx1.root / 'opt/memos/.af-version').read_text().strip(), '26.11.3')

        r_nightly = fx1.run('update', AF_UPDATE_CHANNEL='nightly', TEST_RELEASES_JSON_FILE=rel_file_1)
        self.assertEqual(r_nightly.returncode, 0, r_nightly.stdout + r_nightly.stderr)
        self.assertEqual((fx1.root / 'opt/memos/.af-version').read_text().strip(), '26.12.0-rc.1')

        # 2. Nightly picks stable when stable is the newest (and upgrades RC -> stable via semver ordering)
        fx1.build_release('26.12.0', arch='linux_amd64', wrapped=False)
        rel_file_2 = write_releases(fx1, [
            {'tag_name': '26.12.0', 'prerelease': False, 'published_at': '2026-12-21T12:00:00Z'},
            {'tag_name': '26.12.0-rc.2', 'prerelease': True, 'published_at': '2026-12-20T18:00:00Z'},
            {'tag_name': '26.12.0-rc.1', 'prerelease': True, 'published_at': '2026-12-20T12:00:00Z'},
        ])
        r_nightly_stable = fx1.run('update', AF_UPDATE_CHANNEL='nightly', TEST_RELEASES_JSON_FILE=rel_file_2)
        self.assertEqual(r_nightly_stable.returncode, 0, r_nightly_stable.stdout + r_nightly_stable.stderr)
        self.assertEqual((fx1.root / 'opt/memos/.af-version').read_text().strip(), '26.12.0')

        # 3. Nightly with AF_TARGET_VERSION (including v-prefixed RC tag) + channel pattern validation
        fx2 = MemosFixture()
        self.addCleanup(fx2.close)
        fx2.build_release('26.12.0-rc.1', arch='linux_amd64', wrapped=False)
        fx2.build_release('26.12.0-rc.2', arch='linux_amd64', wrapped=False)
        fx2.build_release('26.12.0-rc.3', arch='linux_amd64', wrapped=False)
        rel_file_3 = write_releases(fx2, [
            {'tag_name': 'v26.12.0-rc.3', 'prerelease': True, 'published_at': '2026-12-20T20:00:00Z'},
            {'tag_name': '26.12.0-rc.2', 'prerelease': True, 'published_at': '2026-12-20T18:00:00Z'},
            {'tag_name': '26.12.0-rc.1', 'prerelease': True, 'published_at': '2026-12-20T12:00:00Z'},
        ])
        r_pin = fx2.run(
            'install',
            AF_UPDATE_CHANNEL='nightly',
            AF_TARGET_VERSION='26.12.0-rc.1',
            TEST_RELEASES_JSON_FILE=rel_file_3,
        )
        self.assertEqual(r_pin.returncode, 0, r_pin.stdout + r_pin.stderr)
        self.assertEqual((fx2.root / 'opt/memos/.af-version').read_text().strip(), '26.12.0-rc.1')

        r_pin_v = fx2.run(
            'update',
            AF_UPDATE_CHANNEL='nightly',
            AF_TARGET_VERSION='v26.12.0-rc.3',
            TEST_RELEASES_JSON_FILE=rel_file_3,
        )
        self.assertEqual(r_pin_v.returncode, 0, r_pin_v.stdout + r_pin_v.stderr)
        self.assertEqual((fx2.root / 'opt/memos/.af-version').read_text().strip(), '26.12.0-rc.3')

        # RC target version refused on stable channel pre-mutation; non-RC prerelease refused on nightly
        for label, ch, bad_target in (
            ('rc_on_stable', 'stable', '26.12.0-rc.1'),
            ('beta_on_nightly', 'nightly', '26.12.0-beta.1'),
            ('invalid_channel', 'beta', '26.11.3'),
        ):
            with self.subTest(bad_channel_target=label):
                fx_bad = MemosFixture()
                self.addCleanup(fx_bad.close)
                rb = fx_bad.run('install', AF_UPDATE_CHANNEL=ch, AF_TARGET_VERSION=bad_target)
                self.assertNotEqual(rb.returncode, 0, f'{label} must fail closed')
                cmds_b = (fx_bad.root / 'commands.jsonl').read_text() if (fx_bad.root / 'commands.jsonl').exists() else ''
                self.assertNotIn('"apt-get"', cmds_b)

        # 4. Nightly asset without a GitHub digest is refused before download/mutation
        fx3 = MemosFixture()
        self.addCleanup(fx3.close)
        fx3.build_release('26.12.0-rc.1', arch='linux_amd64', wrapped=False)
        rel_no_digest = write_releases(fx3, [
            {'tag_name': '26.12.0-rc.1', 'prerelease': True, 'digest_mode': 'missing_digest'},
        ])
        r_nodig = fx3.run('install', AF_UPDATE_CHANNEL='nightly', TEST_RELEASES_JSON_FILE=rel_no_digest)
        self.assertNotEqual(r_nodig.returncode, 0)
        self.assertIn('missing a required GitHub sha256 digest', r_nodig.stdout + r_nodig.stderr)
        self.assertFalse((fx3.root / 'opt/memos').exists())
        self.assertFalse((fx3.root / 'install/.memos.lock').exists())

        # 5. Tags outside the Nightly regex pattern are ignored
        fx4 = MemosFixture()
        self.addCleanup(fx4.close)
        fx4.build_release('26.12.0-rc.1', arch='linux_amd64', wrapped=False)
        fx4.build_release('26.13.0-beta.1', arch='linux_amd64', wrapped=False)
        rel_mixed = write_releases(fx4, [
            {'tag_name': '26.13.0-beta.1', 'prerelease': True, 'published_at': '2026-12-22T12:00:00Z'},
            {'tag_name': 'nightly-20261222', 'prerelease': True, 'published_at': '2026-12-22T12:00:00Z'},
            {'tag_name': '26.12.0-rc.1', 'prerelease': True, 'published_at': '2026-12-20T12:00:00Z'},
            {'tag_name': '26.11.3', 'prerelease': False, 'published_at': '2026-12-19T12:00:00Z'},
        ])
        r_pat = fx4.run('install', AF_UPDATE_CHANNEL='nightly', TEST_RELEASES_JSON_FILE=rel_mixed)
        self.assertEqual(r_pat.returncode, 0, r_pat.stdout + r_pat.stderr)
        self.assertEqual((fx4.root / 'opt/memos/.af-version').read_text().strip(), '26.12.0-rc.1')


class MemosCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "memos")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == '__main__':
    unittest.main()
