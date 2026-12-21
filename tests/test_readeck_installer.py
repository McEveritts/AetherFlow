#!/usr/bin/env python3
"""Mocked lifecycle tests for the Readeck AetherMarketplace installer and remover."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions, replace_paths_once
import test_marketplace_catalog_lifecycle_matrix as matrix  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]

FAST_SH_NOOP = '''#!/bin/sh
printf '%s %s\\n' "${0##*/}" "$*" >> "${TEST_ROOT:-__TEST_ROOT__}/commands.log"
if [ "${0##*/}" = "apt-get" ]; then
    case " $* " in
        *" python3-tomli "*) : > "${TEST_ROOT:-__TEST_ROOT__}/.mock-tomli-installed" ;;
    esac
fi
exit 0
'''

FAST_SH_MOUNTPOINT = '''#!/bin/sh
printf 'mountpoint %s\\n' "$*" >> "${TEST_ROOT:-__TEST_ROOT__}/commands.log"
exit 1
'''

FAST_SH_SYSTEMCTL = '''#!/bin/sh
ROOT="${TEST_ROOT:-__TEST_ROOT__}"
printf 'systemctl %s\\n' "$*" >> "${ROOT}/commands.log"
action=""
unit=""
has_now=0
has_quiet=0
for arg in "$@"; do
    case "$arg" in
        --) continue ;;
        --now) has_now=1; continue ;;
        --quiet|-q) has_quiet=1; continue ;;
        -*) continue ;;
    esac
    if [ -z "$action" ]; then
        action="$arg"
    else
        unit="$arg"
    fi
done
unit_base="${unit%.service}"
running_flag="${ROOT}/svc-${unit_base}.running"
enabled_flag="${ROOT}/svc-${unit_base}.enabled"
unit_file="${ROOT}/etc/systemd/system/${unit_base}.service"

case "$action" in
    daemon-reload|reset-failed)
        exit 0
        ;;
    enable)
        : > "$enabled_flag"
        [ "$has_now" -eq 1 ] && : > "$running_flag"
        exit 0
        ;;
    disable)
        rm -f "$enabled_flag"
        exit 0
        ;;
    start|restart)
        if [ "$unit_base" = "af-readeck" ] && grep -q '"TEST_RESTART_FAIL"[[:space:]]*:[[:space:]]*"1"' "${ROOT}/.af-test-state.json" 2>/dev/null; then
            if [ ! -e "${ROOT}/.restart-fail-fired" ]; then
                : > "${ROOT}/.restart-fail-fired"
                exit 1
            fi
        fi
        : > "$running_flag"
        exit 0
        ;;
    stop)
        rm -f "$running_flag"
        exit 0
        ;;
    is-active)
        if [ -e "$running_flag" ]; then
            [ "$has_quiet" -eq 0 ] && echo active
            exit 0
        else
            [ "$has_quiet" -eq 0 ] && echo inactive
            exit 3
        fi
        ;;
    is-enabled)
        if [ -e "$enabled_flag" ]; then
            [ "$has_quiet" -eq 0 ] && echo enabled
            exit 0
        else
            [ "$has_quiet" -eq 0 ] && echo disabled
            exit 1
        fi
        ;;
    show)
        load=not-found; [ -e "$unit_file" ] && load=loaded
        active=inactive; pid=0; [ -e "$running_flag" ] && { active=active; pid=4321; }
        ufs=not-found
        if [ -e "$enabled_flag" ]; then
            ufs=enabled
        elif [ -e "$unit_file" ]; then
            ufs=disabled
        fi
        printf 'LoadState=%s\\nActiveState=%s\\nMainPID=%s\\nUnitFileState=%s\\n' "$load" "$active" "$pid" "$ufs"
        exit 0
        ;;
esac
exit 0
'''

MOCK_COMMAND = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import sys

DEFAULT_ROOT = '__TEST_ROOT__'
root = Path(os.environ.get('TEST_ROOT') or DEFAULT_ROOT)
state_file = root / '.af-test-state.json'
state = json.loads(state_file.read_text(encoding='utf-8')) if state_file.exists() else {}

command = Path(sys.argv[0]).name
args = sys.argv[1:]

with (root / 'commands.log').open('a', encoding='utf-8') as log:
    log.write(command + ' ' + ' '.join(args) + '\n')

def _env(key, default=''):
    return os.environ.get(key, state.get(key, default))

if command == 'dpkg':
    if '--print-architecture' in args:
        print(_env('TEST_ARCH', 'amd64'))
        sys.exit(0)
    if '--compare-versions' in args:
        sys.path.insert(0, str(Path('__HELPERS_DIR__')))
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    sys.exit(0)

if command == 'id':
    users_file = root / 'mock-users.json'
    users = set(json.loads(users_file.read_text(encoding='utf-8'))) if users_file.exists() else set()
    target_user = args[-1]
    if target_user in users:
        print('999')
        sys.exit(0)
    sys.exit(1)

if command == 'useradd':
    users_file = root / 'mock-users.json'
    users = set(json.loads(users_file.read_text(encoding='utf-8'))) if users_file.exists() else set()
    users.add(args[-1])
    users_file.write_text(json.dumps(sorted(users)), encoding='utf-8')
    sys.exit(0)

if command == 'getent':
    db, name = args[0], args[1]
    users_file = root / 'mock-users.json'
    users = set(json.loads(users_file.read_text(encoding='utf-8'))) if users_file.exists() else set()
    if name in users:
        print(f'{name}:x:999:999::/var/lib/{name}:/usr/sbin/nologin')
        sys.exit(0)
    sys.exit(2)

if command in ('userdel', 'groupdel'):
    users_file = root / 'mock-users.json'
    users = set(json.loads(users_file.read_text(encoding='utf-8'))) if users_file.exists() else set()
    if command == 'groupdel':
        users.discard(args[-1])
        users_file.write_text(json.dumps(sorted(users)), encoding='utf-8')
    with (root / 'purged-accounts.log').open('a', encoding='utf-8') as fh:
        fh.write(f'{command} {args[-1]}\n')
    sys.exit(0)

if command == 'runuser':
    # Record cwd and argv so tests can assert cwd == /var/lib/readeck and env -i scrubbing
    with (root / 'runuser.log').open('a', encoding='utf-8') as fh:
        fh.write(json.dumps({'cwd': os.getcwd(), 'args': args}) + '\n')
    sep = args.index('--')
    sub_cmd = args[sep + 1:]
    os.execvp(sub_cmd[0], sub_cmd)

if command == 'curl':
    url = next((a for a in reversed(args) if a.startswith('http://') or a.startswith('https://')), '')
    out_path = None
    for idx, arg in enumerate(args):
        if arg in ('-o', '--output') and idx + 1 < len(args):
            out_path = args[idx + 1]

    # Readiness probe
    if '/api/info' in url:
        with (root / 'readiness.log').open('a', encoding='utf-8') as fh:
            fh.write(json.dumps({'url': url, 'insecure': '-k' in args}) + '\n')
        if _env('TEST_READINESS_FAIL') == '1':
            sys.exit(7)
        body = json.dumps({'version': {'canonical': _env('TEST_VERSION', '0.23.6')}}).encode()
        if out_path and out_path != '/dev/null':
            Path(out_path).write_bytes(body)
        else:
            sys.stdout.buffer.write(body)
        sys.exit(0)

    # Onboarding probe
    if '/onboarding' in url:
        with (root / 'onboarding.log').open('a', encoding='utf-8') as fh:
            fh.write(json.dumps({
                'url': url,
                'insecure': '-k' in args,
                'follow_redirects': ('-L' in args or '--location' in args),
            }) + '\n')
        if _env('TEST_ONBOARDING_CONN_FAIL') == '1':
            sys.exit(7)
        status_override = _env('TEST_ONBOARDING_STATUS', '')
        if status_override:
            code = status_override
        else:
            import tomllib
            has_any_user = False
            cfg_path = root / 'etc/readeck/readeck.toml'
            if cfg_path.is_file():
                cfg_parsed = tomllib.loads(cfg_path.read_text(encoding='utf-8'))
                db_src = (cfg_parsed.get('database') or {}).get('source', '')
                data_dir = (cfg_parsed.get('main') or {}).get('data_directory', '') or str(root / 'var/lib/readeck')
                if db_src.startswith('postgres://') or db_src.startswith('postgresql://'):
                    db_store_path = root / 'mock-users-db.json'
                    if db_store_path.is_file():
                        store = json.loads(db_store_path.read_text(encoding='utf-8'))
                        has_any_user = bool(store.get(db_src))
                else:
                    sq_path = None
                    if not db_src:
                        sq_path = Path(data_dir) / 'db.sqlite3'
                    elif db_src.startswith('sqlite3:') or db_src.startswith('sqlite:'):
                        rest = db_src.split(':', 1)[1]
                        if rest.startswith('file:'):
                            rest = rest[5:]
                        rest = rest.split('?', 1)[0]
                        if rest.startswith('///'):
                            sq_path = Path('/' + rest.lstrip('/'))
                        elif os.path.isabs(rest):
                            sq_path = Path(rest)
                        else:
                            sq_path = (root / 'var/lib/readeck') / rest
                    if sq_path is not None and sq_path.is_file():
                        has_any_user = ':user=' in sq_path.read_text(encoding='utf-8', errors='replace')
            code = '303' if has_any_user else '200'
        if '-w' in args:
            sys.stdout.write(code)
        sys.exit(0)

    # All Codeberg fetches must use HTTPS-only flags
    assert '--proto' in args and '=https' in args, f'Missing --proto =https in curl args: {args}'
    assert '--proto-redir' in args, f'Missing --proto-redir in curl args: {args}'
    assert url.startswith('https://codeberg.org/'), f'Unexpected URL: {url}'

    version = _env('TEST_VERSION', '0.23.6')
    arch = _env('TEST_READECK_ARCH', 'linux-amd64')
    asset_name = f'readeck-{version}-{arch}'
    bin_url = f'https://codeberg.org/readeck/readeck/releases/download/{version}/{asset_name}'
    sha_url = f'{bin_url}.sha256'

    if '/api/v1/repos/readeck/readeck/releases' in url:
        if _env('TEST_API_FAIL') == '1':
            sys.exit(22)
        if url.endswith('/releases/latest') and _env('TEST_LATEST_FAIL') == '1':
            sys.exit(22)
        if '/releases/tags/' in url:
            req_tag = url.rsplit('/releases/tags/', 1)[1].lstrip('vV')
            if _env('TEST_TAG_MISSING') == '1':
                sys.exit(22)
            tag_ver = _env('TEST_TAG_RETURN_VERSION') or req_tag
            tag_asset = f'readeck-{tag_ver}-{arch}'
            tag_bin = _env('TEST_BAD_BIN_URL') or f'https://codeberg.org/readeck/readeck/releases/download/{tag_ver}/{tag_asset}'
            tag_sha = _env('TEST_BAD_SHA_URL') or f'{tag_bin}.sha256'
            payload = {
                'tag_name': tag_ver,
                'draft': False,
                'prerelease': False,
                'assets': [
                    {'name': tag_asset, 'browser_download_url': tag_bin},
                    {'name': f'{tag_asset}.sha256', 'browser_download_url': tag_sha},
                ],
            }
        elif 'limit=10' in url:
            if _env('TEST_LIST_FAIL') == '1':
                sys.exit(22)
            # Include a draft and a prerelease before the first stable release
            payload = [
                {
                    'tag_name': '0.99.0',
                    'draft': True,
                    'prerelease': False,
                    'assets': [
                        {'name': f'readeck-0.99.0-{arch}', 'browser_download_url': f'https://codeberg.org/readeck/readeck/releases/download/0.99.0/readeck-0.99.0-{arch}'},
                        {'name': f'readeck-0.99.0-{arch}.sha256', 'browser_download_url': f'https://codeberg.org/readeck/readeck/releases/download/0.99.0/readeck-0.99.0-{arch}.sha256'},
                    ],
                },
                {
                    'tag_name': '0.98.0-rc1',
                    'draft': False,
                    'prerelease': True,
                    'assets': [
                        {'name': f'readeck-0.98.0-rc1-{arch}', 'browser_download_url': f'https://codeberg.org/readeck/readeck/releases/download/0.98.0-rc1/readeck-0.98.0-rc1-{arch}'},
                        {'name': f'readeck-0.98.0-rc1-{arch}.sha256', 'browser_download_url': f'https://codeberg.org/readeck/readeck/releases/download/0.98.0-rc1/readeck-0.98.0-rc1-{arch}.sha256'},
                    ],
                },
                {
                    'tag_name': version,
                    'draft': False,
                    'prerelease': False,
                    'assets': [
                        {'name': asset_name, 'browser_download_url': _env('TEST_BAD_BIN_URL') or bin_url},
                        {'name': f'{asset_name}.sha256', 'browser_download_url': _env('TEST_BAD_SHA_URL') or sha_url},
                    ],
                },
            ]
        else:
            payload = {
                'tag_name': version,
                'draft': False,
                'prerelease': False,
                'assets': [
                    {'name': asset_name, 'browser_download_url': _env('TEST_BAD_BIN_URL') or bin_url},
                    {'name': f'{asset_name}.sha256', 'browser_download_url': _env('TEST_BAD_SHA_URL') or sha_url},
                ],
            }
        data = json.dumps(payload).encode()
        if out_path:
            Path(out_path).write_bytes(data)
        else:
            sys.stdout.buffer.write(data)
        sys.exit(0)

    if url.endswith('.sha256'):
        assert '--max-filesize' in args, f'Missing --max-filesize on .sha256 fetch: {args}'
        if _env('TEST_SHA_MISSING') == '1':
            sys.exit(22)
        if _env('TEST_SHA_HTML') == '1':
            content = b'<!DOCTYPE html><html><body>502 Bad Gateway</body></html>\n'
        elif _env('TEST_SHA_WRONG_FILENAME') == '1':
            content = ('a' * 64 + ' *readeck-0.23.6-linux-arm64\n').encode()
        else:
            dl_asset = url.rsplit('/', 1)[1][:-len('.sha256')]
            dl_ver = url.rsplit('/', 2)[1]
            fixture_bin = root / 'fixtures' / f'readeck-{dl_ver}.bin'
            if not fixture_bin.exists():
                fixture_bin = root / 'fixtures' / 'readeck-default.bin'
            digest = _env('TEST_BAD_SHA256') or hashlib.sha256(fixture_bin.read_bytes()).hexdigest()
            content = f'{digest} *{dl_asset}\n'.encode()
        if out_path:
            Path(out_path).write_bytes(content)
        else:
            sys.stdout.buffer.write(content)
        sys.exit(0)

    if '/releases/download/' in url:
        dl_ver = url.rsplit('/', 2)[1]
        fixture_bin = root / 'fixtures' / f'readeck-{dl_ver}.bin'
        if not fixture_bin.exists():
            fixture_bin = root / 'fixtures' / 'readeck-default.bin'
        raw = fixture_bin.read_bytes()
        if _env('TEST_CORRUPT_BIN') == '1':
            raw = raw + b'\n# corrupted'
        if out_path:
            Path(out_path).write_bytes(raw)
        else:
            sys.stdout.buffer.write(raw)
        sys.exit(0)

    sys.exit(22)

if command in ('pg_dump', 'psql'):
    pg_pw = os.environ.get('PGPASSWORD', '')
    assert pg_pw, f'{command} invoked without PGPASSWORD in environment'
    for a in args:
        assert pg_pw not in a, f'{command} received PGPASSWORD in argv!'
    phase = 'dump' if command == 'pg_dump' else 'query'
    if command == 'psql':
        if '--single-transaction' in args and '--command=ROLLBACK' in args:
            phase = 'preflight'
        elif '--single-transaction' in args:
            phase = 'restore'
    with (root / 'pg.log').open('a', encoding='utf-8') as fh:
        fh.write(json.dumps({
            'cmd': command,
            'phase': phase,
            'args': args,
            'pgpassword_set': bool(pg_pw),
            'pgsslmode': os.environ.get('PGSSLMODE', ''),
        }) + '\n')
    if command == 'pg_dump':
        if _env('TEST_PG_DUMP_FAIL') == '1':
            sys.stderr.write('pg_dump: connection to server failed\n')
            sys.exit(1)
        sys.stdout.write('-- Mock PostgreSQL dump for Readeck\nSELECT 1;\n')
        sys.exit(0)
    if phase == 'preflight':
        if _env('TEST_PG_PREFLIGHT_FAIL') == '1':
            sys.stderr.write('psql: preflight rollback check failed\n')
            sys.exit(1)
        sys.exit(0)
    if phase == 'restore':
        if _env('TEST_PG_RESTORE_FAIL') == '1':
            sys.stderr.write('psql: restore failed\n')
            sys.exit(1)
        sys.exit(0)
    if '--tuples-only' in args:
        sys.stdout.write('SELECT 1;\n')
    sys.exit(0)

raise RuntimeError(f'Unhandled mock command: {command} {args}')
'''


def make_fake_readeck_binary(version: str, root: Path) -> bytes:
    """Create an executable mock readeck binary supporting `user -dry-run -json` and `version`."""
    script = f'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import sys
try:
    import tomllib
except ModuleNotFoundError:
    import tomli as tomllib

ROOT = Path({str(root)!r})
VERSION = {version!r}
args = sys.argv[1:]

state_file = ROOT / '.af-test-state.json'
state = json.loads(state_file.read_text(encoding='utf-8')) if state_file.exists() else {{}}

if args and args[0] == 'user':
    cfg = args[args.index('-config') + 1]
    user = args[args.index('-user') + 1]
    dry_run = '-dry-run' in args
    want_json = '-json' in args
    has_group = '-group' in args
    has_email = '-email' in args
    email = args[args.index('-email') + 1] if has_email else None

    # Record observed runtime environment keys (never values!) & cwd
    with (ROOT / 'readeck-env.log').open('a', encoding='utf-8') as fh:
        fh.write(json.dumps({{
            'dry_run': dry_run,
            'cwd': os.getcwd(),
            'env_keys': sorted(os.environ.keys()),
            'home': os.environ.get('HOME', ''),
            'lc_all': os.environ.get('LC_ALL', ''),
            'has_canary': 'ROOT_SECRET_CANARY' in os.environ,
            'has_group': has_group,
            'has_email': has_email,
        }}) + '\\n')

    cfg_data = tomllib.loads(Path(cfg).read_text(encoding='utf-8'))
    data_dir = (cfg_data.get('main') or {{}}).get('data_directory', '')
    db_source = (cfg_data.get('database') or {{}}).get('source', '')

    # Determine virtual user store keyed by database.source
    db_store_path = ROOT / 'mock-users-db.json'
    db_store = json.loads(db_store_path.read_text(encoding='utf-8')) if db_store_path.exists() else {{}}

    # Resolve sqlite file: relative sqlite3: paths resolve against cwd (APP_DATA_DIR), not data_directory
    sqlite_path = None
    if db_source.startswith('sqlite3:') or db_source.startswith('sqlite:'):
        rest = db_source.split(':', 1)[1]
        if rest.startswith('file:'):
            rest = rest[5:]
        rest = rest.split('?', 1)[0]
        if rest.startswith('///'):
            sqlite_path = Path('/' + rest.lstrip('/'))
        elif os.path.isabs(rest):
            sqlite_path = Path(rest)
        else:
            sqlite_path = Path(os.getcwd()) / rest
    elif not db_source and data_dir:
        sqlite_path = Path(data_dir) / 'db.sqlite3'

    # For SQLite backends, check ONLY the actual SQLite file on disk so rollbacks clear users accurately.
    # For non-SQLite backends (e.g. PostgreSQL), consult mock-users-db.json keyed by database.source.
    existing_meta = {{}}
    if sqlite_path is not None:
        users_for_source = set()
        if sqlite_path.is_file() and not sqlite_path.is_symlink():
            for line in sqlite_path.read_text(encoding='utf-8', errors='replace').splitlines():
                if ':user=' in line:
                    parts = dict(
                        kv.split('=', 1)
                        for kv in line.split(':')
                        if '=' in kv
                    )
                    u_part = parts.get('user', '')
                    if u_part:
                        users_for_source.add(u_part)
                        existing_meta[u_part] = parts
    else:
        users_for_source = set(db_store.get(db_source, []))

    force_exists = state.get('TEST_FORCE_USER_EXISTS') == '1'
    exists = force_exists or (user in users_for_source)

    if dry_run:
        if state.get('TEST_DRY_RUN_FAIL') == '1':
            sys.stderr.write('database connection refused\\n')
            sys.exit(1)
        # Emit a slog-style JSON line first to verify parser ignores slog lines
        print(json.dumps({{'level': 'INFO', 'msg': 'checking user'}}))
        res = {{
            'exists': exists,
            'status': 'update' if exists else 'create',
            'message': f'User "{{user}}" successfully {{"updated" if exists else "created"}}',
            'flags': {{'user': user, 'email': email or f'{{user}}@localhost', 'dry_run': True}},
        }}
        if want_json:
            print(json.dumps(res))
        else:
            print(res['message'])
        sys.exit(0)

    if state.get('TEST_SEED_FAIL') == '1':
        sys.stderr.write('simulated readeck user failure\\n')
        sys.exit(1)

    prev = existing_meta.get(user, {{}})
    group = args[args.index('-group') + 1] if has_group else prev.get('group', 'user')
    eff_email = email if has_email else prev.get('email', f'{{user}}@localhost')
    pw_spec = args[args.index('-password') + 1]
    assert pw_spec.startswith('env:'), f'Password must be passed via env:VAR, got {{pw_spec!r}}'
    env_var = pw_spec.split(':', 1)[1]
    pw_val = os.environ.get(env_var, '')
    assert pw_val, f'Environment variable {{env_var}} is empty'

    if sqlite_path is not None:
        sqlite_path.parent.mkdir(parents=True, exist_ok=True)
        pw_hash = hashlib.sha256(pw_val.encode('utf-8')).hexdigest()[:12]
        sqlite_path.write_text(
            f'readeck-db-v{{VERSION}}:user={{user}}:group={{group}}:email={{eff_email}}:pwhash={{pw_hash}}\\n',
            encoding='utf-8',
        )
        if state.get('TEST_CREATE_WAL_SIDECARS') == '1':
            Path(str(sqlite_path) + '-wal').write_text('wal-data\\n', encoding='utf-8')
            Path(str(sqlite_path) + '-shm').write_text('shm-data\\n', encoding='utf-8')

    users_for_source.add(user)
    db_store[db_source] = sorted(users_for_source)
    db_store_path.write_text(json.dumps(db_store), encoding='utf-8')

    pw_hash = hashlib.sha256(pw_val.encode('utf-8')).hexdigest()[:12]
    with (ROOT / 'seed-events.log').open('a', encoding='utf-8') as fh:
        fh.write(
            f'version={{VERSION}} user={{user}} group={{group}} email={{eff_email}} '
            f'has_group={{has_group}} has_email={{has_email}} '
            f'pw_spec={{pw_spec}} pw_len={{len(pw_val)}} pw_hash={{pw_hash}} '
            f'db_source={{db_source}}\\n'
        )
    res = {{
        'exists': exists,
        'status': 'update' if exists else 'create',
        'message': f'User "{{user}}" successfully {{"updated" if exists else "created"}}',
        'flags': {{'user': user, 'group': group, 'email': eff_email, 'password': pw_spec}},
    }}
    if want_json:
        print(json.dumps(res))
    else:
        print(res['message'])
    sys.exit(0)

if args and args[0] in ('version', '--version'):
    print(f'readeck version: {{VERSION}}')
    sys.exit(0)

sys.exit(0)
'''
    return script.encode('utf-8')


@unittest.skipUnless(os.name == 'posix' and shutil.which('bash'), 'Requires Linux Bash')
class ReadeckInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(dir='/var/tmp', prefix='af-readeck-test-')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

        for rel in (
            'mock-bin',
            'fixtures',
            'opt/AetherFlow/packages',
            'etc/systemd/system',
            'var/log/aetherflow',
            'var/backups',
            'var/tmp',
            'install',
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        self.path_replacements = [
            ('/etc/systemd/system/', f'{self.root}/etc/systemd/system/'),
            ('/var/log/aetherflow/', f'{self.root}/var/log/aetherflow/'),
            ('/var/backups/', f'{self.root}/var/backups/'),
            ('/var/lib/', f'{self.root}/var/lib/'),
            ('/var/tmp', f'{self.root}/var/tmp'),
            ('/opt/', f'{self.root}/opt/'),
            ('/etc/', f'{self.root}/etc/'),
            ('/home/', f'{self.root}/home/'),
            ('/install', f'{self.root}/install'),
        ]

        # Build rebased common.sh using real production helpers from packages/lib/*.sh
        helpers = common_functions(
            'log', 'log_info', 'log_warn', 'log_error',
            'print_info', 'print_warn', 'print_error',
            'timestamp', 'report_progress', 'safe_rm_rf',
            'safe_config_python', 'validate_config_paths', 'write_config_file',
            'set_config_value', 'set_config_file_mode',
            'verify_sha256', 'verify_download_sha256', 'download_file', 'curl',
            'check_disk_space', 'snapshot_app_state', 'restore_app_state',
            'configured_database_connection', 'configured_postgresql_cleanup',
            'backup_configured_database', 'restore_configured_database',
            'af_archive_state_paths_nofollow_ok',
            'stage_app_archive', 'rollback_app_archive_update', 'finish_app_archive_update',
            'prune_app_archive_backups', 'purge_app_archive_backups',
            'safe_restore_path_from_backup',
            'queue_app_version', 'commit_app_versions', 'write_app_version',
            'systemd_unit_inactive', 'stop_systemd_unit', 'quiesce_services_for_rollback',
            'purge_systemd_unit', 'purge_system_user',
            'verify_systemd_service_active', 'resolve_app_readiness_path', 'wait_for_service_ready',
            'lock_path', 'retained_lock_path', 'legacy_swizzin_lock_path', 'remove_legacy_swizzin_lock',
            'has_lock', 'write_lock', 'remove_lock', 'purge_app_backups',
        )
        helpers = replace_paths_once(helpers, self.path_replacements)

        common_sh = self.root / 'opt/AetherFlow/packages/common.sh'
        common_sh.write_text(
            f'''#!/bin/bash
set -euo pipefail
umask 077
export LOCK_DIR="{self.root}/install"
export AF_REQUIRE_DOWNLOAD_SHA256=1
export AF_CERTBOT_SYNC_BIN="{self.root}/no-certbot"
export AF_JOB_SCRATCH_ROOT="{self.root}/var/tmp"
declare -ag AF_PENDING_VERSION_PATHS=() AF_PENDING_VERSION_VALUES=()
require_root() {{ :; }}
af_ensure_lock_dir() {{ mkdir -p -m 0750 "$1"; }}
''' + helpers + '\n',
            encoding='utf-8',
        )

        # Create fast /bin/sh shims for hot mocks
        for cmd in ('apt-get', 'chown', 'sleep'):
            p = self.root / 'mock-bin' / cmd
            p.write_text(FAST_SH_NOOP.replace('__TEST_ROOT__', str(self.root)), encoding='utf-8')
            p.chmod(0o755)
        mp = self.root / 'mock-bin' / 'mountpoint'
        mp.write_text(FAST_SH_MOUNTPOINT.replace('__TEST_ROOT__', str(self.root)), encoding='utf-8')
        mp.chmod(0o755)
        sc = self.root / 'mock-bin' / 'systemctl'
        sc.write_text(FAST_SH_SYSTEMCTL.replace('__TEST_ROOT__', str(self.root)), encoding='utf-8')
        sc.chmod(0o755)

        # Create Python mock executables for stateful commands
        rendered_mock = (
            MOCK_COMMAND
            .replace('__TEST_ROOT__', str(self.root))
            .replace('__HELPERS_DIR__', str(Path(__file__).resolve().parent))
        )
        for cmd in (
            'dpkg', 'id', 'useradd', 'userdel', 'groupdel',
            'getent', 'runuser', 'curl', 'pg_dump', 'psql',
        ):
            p = self.root / 'mock-bin' / cmd
            p.write_text(rendered_mock, encoding='utf-8')
            p.chmod(0o755)

        # Fixture binaries
        (self.root / 'fixtures/readeck-0.23.6.bin').write_bytes(make_fake_readeck_binary('0.23.6', self.root))
        (self.root / 'fixtures/readeck-0.24.0.bin').write_bytes(make_fake_readeck_binary('0.24.0', self.root))
        (self.root / 'fixtures/readeck-default.bin').write_bytes(make_fake_readeck_binary('0.23.6', self.root))

        self.app_dir = self.root / 'opt/readeck'
        self.binary = self.app_dir / 'readeck'
        self.version_file = self.app_dir / '.af-version'
        self.data_dir = self.root / 'var/lib/readeck'
        self.config_dir = self.root / 'etc/readeck'
        self.config_file = self.config_dir / 'readeck.toml'
        self.unit_file = self.root / 'etc/systemd/system/af-readeck.service'
        self.lock_file = self.root / 'install/.readeck.lock'
        self.retained_file = self.root / 'install/.readeck.retained'
        self.install_log = self.root / 'var/log/aetherflow/install-readeck.log'
        self.remove_log = self.root / 'var/log/aetherflow/remove-readeck.log'

        # Hermetic allowlisted child environment
        allowlisted_env = {
            k: os.environ[k]
            for k in ('PATH', 'HOME', 'LANG', 'LC_ALL', 'TMPDIR')
            if k in os.environ
        }
        self.base_env = {
            **allowlisted_env,
            'PATH': f"{self.root}/mock-bin:{allowlisted_env.get('PATH', '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin')}",
            'TMPDIR': str(self.root / 'var/tmp'),
            'TEST_ROOT': str(self.root),
            'MASTER_USER': 'afadmin',
            'MASTER_PASS': 'SuperSecretAdminPass!2026',
            'AF_READINESS_ATTEMPTS': '2',
        }

    def run_script(self, kind='install', test_state=None, cwd=None, **env_overrides):
        src_path = ROOT / f'packages/package/{kind}/{kind}package-readeck'
        rebased = replace_paths_once(src_path.read_text(encoding='utf-8'), self.path_replacements)
        script_path = self.root / f'{kind}package-readeck'
        script_path.write_text(rebased, encoding='utf-8')
        script_path.chmod(0o755)

        state = dict(test_state or {})
        (self.root / '.af-test-state.json').write_text(json.dumps(state), encoding='utf-8')
        (self.root / '.restart-fail-fired').unlink(missing_ok=True)

        run_env = dict(self.base_env)
        for key, value in env_overrides.items():
            if value is None:
                run_env.pop(key, None)
            else:
                run_env[key] = str(value)

        return subprocess.run(
            ['bash', str(script_path)],
            env=run_env,
            cwd=cwd or str(self.root),
            capture_output=True,
            text=True,
            timeout=120,
        )

    def read_onboarding(self) -> list[dict]:
        log = self.root / 'onboarding.log'
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text(encoding='utf-8').splitlines() if line.strip()]

    def read_pg_log(self) -> list[dict]:
        log = self.root / 'pg.log'
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text(encoding='utf-8').splitlines() if line.strip()]

    def read_commands(self) -> str:
        log = self.root / 'commands.log'
        return log.read_text(encoding='utf-8') if log.exists() else ''

    def read_install_log(self) -> str:
        return self.install_log.read_text(encoding='utf-8') if self.install_log.exists() else ''

    def read_readiness(self) -> list[dict]:
        log = self.root / 'readiness.log'
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text(encoding='utf-8').splitlines() if line.strip()]

    def assertNoSecretsLeaked(self, result, secrets):
        combined = (
            result.stdout
            + '\n'
            + result.stderr
            + '\n'
            + self.read_commands()
            + '\n'
            + self.read_install_log()
        )
        for secret in secrets:
            if secret:
                self.assertNotIn(secret, combined, f'Secret leaked into output/logs')

    def test_fresh_install_default_port_checksum_config_unit_and_secret_hygiene(self):
        result = self.run_script(
            'install',
            test_state={'TEST_CREATE_WAL_SIDECARS': '1'},
            ROOT_SECRET_CANARY='DoNotLeakIntoReadeckChild',
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

        # Progress milestones 0..100
        self.assertIn('[PROGRESS:10]', result.stdout)
        self.assertIn('[PROGRESS:45]', result.stdout)
        self.assertIn('[PROGRESS:90]', result.stdout)
        self.assertIn('[PROGRESS:100]', result.stdout)

        # Binary, version receipt, and version command compatibility
        self.assertTrue(self.binary.is_file())
        self.assertEqual(self.binary.stat().st_mode & 0o777, 0o755)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        ver_out = subprocess.run([str(self.binary), 'version'], capture_output=True, text=True, timeout=120)
        self.assertRegex(ver_out.stdout, r'readeck version:\s*v?([0-9][^\s]*)')

        # Lock written
        self.assertTrue(self.lock_file.is_file())
        self.assertFalse(self.retained_file.exists())

        # Config file content & 0640 permissions + root:readeck ownership + valid TOML
        self.assertTrue(self.config_file.is_file())
        self.assertEqual(self.config_file.stat().st_mode & 0o777, 0o640)
        self.assertIn(f'chown -h root:readeck {self.config_file}', self.read_commands())
        cfg_text = self.config_file.read_text(encoding='utf-8')
        parsed = tomllib.loads(cfg_text)
        self.assertEqual(parsed['server']['host'], '127.0.0.1')
        self.assertEqual(parsed['server']['port'], 8457)
        self.assertEqual(parsed['server']['trusted_proxies'], ['127.0.0.0/8', '::1/128'])
        self.assertEqual(parsed['main']['data_directory'], str(self.data_dir))
        self.assertEqual(parsed['database']['source'], f'sqlite3:{self.data_dir}/db.sqlite3')
        secret_val = parsed['main']['secret_key']
        self.assertGreaterEqual(len(secret_val), 48)

        # Secrets never leaked in stdout, stderr, commands.log, or install-readeck.log
        self.assertTrue(self.install_log.is_file())
        self.assertNoSecretsLeaked(result, [secret_val, 'SuperSecretAdminPass!2026', 'DoNotLeakIntoReadeckChild'])

        # Admin user seeded via env:AF_READECK_ADMIN_PASS and DB + WAL/SHM perms 0600
        seed_log = (self.root / 'seed-events.log').read_text(encoding='utf-8')
        self.assertIn('user=afadmin group=admin', seed_log)
        self.assertIn('pw_spec=env:AF_READECK_ADMIN_PASS', seed_log)
        for db_f in ('db.sqlite3', 'db.sqlite3-wal', 'db.sqlite3-shm'):
            p = self.data_dir / db_f
            self.assertTrue(p.is_file(), db_f)
            self.assertEqual(p.stat().st_mode & 0o777, 0o600, db_f)

        # Verify runuser ran from /var/lib/readeck with env -i scrubbing
        env_records = [
            json.loads(line)
            for line in (self.root / 'readeck-env.log').read_text(encoding='utf-8').splitlines()
        ]
        self.assertGreaterEqual(len(env_records), 2)
        for rec in env_records:
            self.assertEqual(rec['cwd'], str(self.data_dir))
            self.assertEqual(rec['home'], str(self.data_dir))
            self.assertEqual(rec['lc_all'], 'C')
            self.assertFalse(rec['has_canary'], f'Root canary leaked into readeck env: {rec}')

        # Systemd unit hardening compatible with af-runner's "go" sandbox drop-in
        unit = self.unit_file.read_text(encoding='utf-8')
        self.assertEqual(self.unit_file.stat().st_mode & 0o777, 0o644)
        for directive in (
            'User=readeck',
            'Group=readeck',
            f'ExecStart={self.binary} serve -config {self.config_file}',
            'NoNewPrivileges=yes',
            'ProtectSystem=strict',
            'ProtectHome=true',
            'PrivateTmp=yes',
            'ProtectKernelTunables=yes',
            'ProtectKernelModules=yes',
            'ProtectKernelLogs=yes',
            'ProtectControlGroups=yes',
            'RestrictNamespaces=yes',
            'LockPersonality=yes',
            'SystemCallArchitectures=native',
            'MemoryDenyWriteExecute=yes',
            'CapabilityBoundingSet=',
            'AmbientCapabilities=',
            'UMask=0077',
            f'ReadWritePaths={self.data_dir}',
        ):
            self.assertIn(directive, unit)

        # Readiness probed /api/info and /onboarding (without following redirects) on 127.0.0.1:8457
        probes = self.read_readiness()
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8457/api/info' for p in probes), probes)
        onb = self.read_onboarding()
        self.assertTrue(
            any(o['url'] == 'http://127.0.0.1:8457/onboarding' and not o['follow_redirects'] for o in onb),
            onb,
        )

        # No leaked staging archives or temp download dirs
        self.assertEqual(list((self.root / 'var/tmp').glob('readeck-*')), [])
        self.assertEqual(list((self.root / 'opt').glob('*stage*')), [])

    def test_supported_architectures_and_unsupported_arch_rejected(self):
        arch_map = [
            ('amd64', 'linux-amd64'),
            ('arm64', 'linux-arm64'),
            ('armhf', 'linux-arm-5'),
            ('i386', 'linux-386'),
        ]
        for deb_arch, readeck_arch in arch_map:
            with self.subTest(arch=deb_arch):
                res = self.run_script(
                    'install',
                    test_state={'TEST_ARCH': deb_arch, 'TEST_READECK_ARCH': readeck_arch},
                    AF_PACKAGE_ACTION='reinstall' if self.lock_file.exists() else 'install',
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn(f'readeck-0.23.6-{readeck_arch}', self.read_commands())

        res_bad = self.run_script('install', test_state={'TEST_ARCH': 's390x'})
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn('Unsupported architecture', res_bad.stdout + res_bad.stderr)
        self.assertNoSecretsLeaked(res_bad, ['SuperSecretAdminPass!2026'])

    def test_releases_fallback_list_and_gated_pinned_fallback(self):
        # 1. /releases/latest fails, /releases?limit=10 succeeds (skipping draft & prerelease)
        res_list = self.run_script(
            'install',
            test_state={'TEST_LATEST_FAIL': '1', 'TEST_VERSION': '0.24.0'},
        )
        self.assertEqual(res_list.returncode, 0, res_list.stdout + res_list.stderr)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.24.0\n')
        self.assertIn('releases?limit=10', self.read_commands())

        # 2. Both API endpoints fail WITHOUT AF_ALLOW_RELEASE_FALLBACK=1 -> fail closed
        res_fail = self.run_script(
            'install',
            test_state={'TEST_API_FAIL': '1'},
            AF_PACKAGE_ACTION='reinstall',
        )
        self.assertNotEqual(res_fail.returncode, 0)
        self.assertIn('AF_ALLOW_RELEASE_FALLBACK=1', res_fail.stdout + res_fail.stderr)
        self.assertNoSecretsLeaked(res_fail, ['SuperSecretAdminPass!2026'])

        # 3. Both API endpoints fail WITH AF_ALLOW_RELEASE_FALLBACK=1 -> pinned fallback + visible warning
        res_fb = self.run_script(
            'install',
            test_state={'TEST_API_FAIL': '1'},
            AF_PACKAGE_ACTION='reinstall',
            AF_ALLOW_RELEASE_FALLBACK='1',
            AF_ALLOW_DOWNGRADE='1',
        )
        self.assertEqual(res_fb.returncode, 0, res_fb.stdout + res_fb.stderr)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        self.assertIn('falling back to pinned', res_fb.stdout + res_fb.stderr)

    def test_tag_missing_and_url_pinning_and_version_mismatch_rejected(self):
        # Missing explicit tag fails closed even if AF_ALLOW_RELEASE_FALLBACK=1
        res_missing = self.run_script(
            'install',
            test_state={'TEST_TAG_MISSING': '1'},
            AF_TARGET_VERSION='0.24.0',
            AF_ALLOW_RELEASE_FALLBACK='1',
        )
        self.assertNotEqual(res_missing.returncode, 0)
        self.assertIn('was not found on Codeberg', res_missing.stdout + res_missing.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertNoSecretsLeaked(res_missing, ['SuperSecretAdminPass!2026'])

        # Mismatched resolved version vs AF_TARGET_VERSION rejected
        res_ver_mismatch = self.run_script(
            'install',
            test_state={'TEST_TAG_RETURN_VERSION': '0.23.6'},
            AF_TARGET_VERSION='0.24.0',
        )
        self.assertNotEqual(res_ver_mismatch.returncode, 0)
        self.assertIn('does not match pinned', res_ver_mismatch.stdout + res_ver_mismatch.stderr)
        self.assertFalse(self.lock_file.exists())

        # Unpinned / hijacked download URL rejected
        res_bad_url = self.run_script(
            'install',
            test_state={'TEST_BAD_BIN_URL': 'https://evil.example/readeck-0.23.6-linux-amd64'},
        )
        self.assertNotEqual(res_bad_url.returncode, 0)
        self.assertIn('Unable to resolve a verified', res_bad_url.stdout + res_bad_url.stderr)
        self.assertFalse(self.lock_file.exists())

        # Unpinned sha256 URL rejected
        res_bad_sha_url = self.run_script(
            'install',
            test_state={'TEST_BAD_SHA_URL': 'https://codeberg.org/readeck/readeck/releases/download/0.23.6/other.sha256'},
        )
        self.assertNotEqual(res_bad_sha_url.returncode, 0)
        self.assertIn('Unable to resolve a verified', res_bad_sha_url.stdout + res_bad_sha_url.stderr)
        self.assertFalse(self.lock_file.exists())

    def test_html_and_wrong_filename_sha256_and_update_time_checksum_failure(self):
        # 1. HTML served as .sha256
        res_html = self.run_script('install', test_state={'TEST_SHA_HTML': '1'})
        self.assertNotEqual(res_html.returncode, 0)
        self.assertIn('HTML', res_html.stdout + res_html.stderr)
        self.assertFalse(self.binary.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertNoSecretsLeaked(res_html, ['SuperSecretAdminPass!2026'])

        # 2. Wrong filename in .sha256
        res_wrong_name = self.run_script('install', test_state={'TEST_SHA_WRONG_FILENAME': '1'})
        self.assertNotEqual(res_wrong_name.returncode, 0)
        self.assertIn('checksum manifest validation failed', res_wrong_name.stdout + res_wrong_name.stderr)
        self.assertFalse(self.binary.exists())

        # 3. Fresh install 0.23.6 succeeds, then update-time checksum failure leaves 0.23.6 intact
        res_ok = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        orig_bin = self.binary.read_bytes()
        orig_cfg = self.config_file.read_text(encoding='utf-8')

        res_upd_bad = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_CORRUPT_BIN': '1'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertNotEqual(res_upd_bad.returncode, 0)
        self.assertIn('Verified download failed', res_upd_bad.stdout + res_upd_bad.stderr)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        self.assertEqual(self.binary.read_bytes(), orig_bin)
        self.assertEqual(self.config_file.read_text(encoding='utf-8'), orig_cfg)
        self.assertTrue((self.root / 'svc-af-readeck.running').exists())
        self.assertNoSecretsLeaked(res_upd_bad, ['SuperSecretAdminPass!2026'])

    def test_port_retention_on_update_and_explicit_port_override(self):
        # Fresh install on custom port 9457
        res1 = self.run_script('install', AF_APP_PORT='9457', AF_BIND_ADDRESS='127.0.0.2')
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(tomllib.loads(self.config_file.read_text(encoding='utf-8'))['server']['port'], 9457)
        self.assertEqual(tomllib.loads(self.config_file.read_text(encoding='utf-8'))['server']['host'], '127.0.0.2')

        # Update WITHOUT AF_APP_PORT retains 9457 and 127.0.0.2
        (self.root / 'readiness.log').unlink(missing_ok=True)
        res2 = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
            AF_APP_PORT=None,
            AF_BIND_ADDRESS=None,
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        parsed2 = tomllib.loads(self.config_file.read_text(encoding='utf-8'))
        self.assertEqual(parsed2['server']['port'], 9457)
        self.assertEqual(parsed2['server']['host'], '127.0.0.2')
        self.assertTrue(any(p['url'] == 'http://127.0.0.2:9457/api/info' for p in self.read_readiness()))

        # Update WITH explicit different AF_APP_PORT applies 8499
        (self.root / 'readiness.log').unlink(missing_ok=True)
        res3 = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
            AF_APP_PORT='8499',
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        parsed3 = tomllib.loads(self.config_file.read_text(encoding='utf-8'))
        self.assertEqual(parsed3['server']['port'], 8499)
        self.assertEqual(parsed3['server']['host'], '127.0.0.2')
        self.assertTrue(any(p['url'] == 'http://127.0.0.2:8499/api/info' for p in self.read_readiness()))

    def test_toml_server_variants_no_duplication_and_corrupt_toml_rejected(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        secret_key = tomllib.loads(self.config_file.read_text(encoding='utf-8'))['main']['secret_key']

        # Rewrite config with indented/spaced/commented [ server ] header, subtable, and email table
        self.config_file.write_text(
            f'''[main]
log_level = "info"
secret_key = "{secret_key}"
data_directory = "{self.data_dir}"

  [ server ] # listener section
  # port = 9999
  host = "127.0.0.1" # loopback
  port = 8457 # default port
  trusted_proxies = ["127.0.0.0/8", "::1/128"]

[server.session]
max_age = 3600

[email]
host = "smtp.example.test"
port = 587

[database]
source = "sqlite3:{self.data_dir}/db.sqlite3"
''',
            encoding='utf-8',
        )
        self.config_file.chmod(0o600)

        res2 = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
            AF_APP_PORT='8511',
            AF_BIND_ADDRESS='127.0.0.3',
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        updated_text = self.config_file.read_text(encoding='utf-8')
        parsed = tomllib.loads(updated_text)
        self.assertEqual(parsed['server']['port'], 8511)
        self.assertEqual(parsed['server']['host'], '127.0.0.3')
        self.assertEqual(parsed['server']['session']['max_age'], 3600)
        self.assertEqual(parsed['email']['host'], 'smtp.example.test')
        self.assertEqual(parsed['email']['port'], 587)
        self.assertEqual(updated_text.lower().count('server ]') + updated_text.lower().count('[server]'), 1)

        # Corrupt TOML fails cleanly before restart
        self.config_file.write_text('[server\nport = "broken\n', encoding='utf-8')
        res_corrupt = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertNotEqual(res_corrupt.returncode, 0)
        self.assertIn('not valid TOML', res_corrupt.stdout + res_corrupt.stderr)

    def test_readiness_honors_configured_prefix_base_url_and_tls(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        secret_key = tomllib.loads(self.config_file.read_text(encoding='utf-8'))['main']['secret_key']

        # 1. Configure prefix + TLS cert_file/key_file
        self.config_file.write_text(
            f'''[main]
log_level = "info"
secret_key = "{secret_key}"
data_directory = "{self.data_dir}"

[server]
host = "127.0.0.1"
port = 8457
prefix = "/readeck"
cert_file = "/etc/readeck/tls.crt"
key_file = "/etc/readeck/tls.key"

[database]
source = "sqlite3:{self.data_dir}/db.sqlite3"
''',
            encoding='utf-8',
        )
        self.config_file.chmod(0o640)
        (self.root / 'readiness.log').unlink(missing_ok=True)
        (self.root / 'onboarding.log').unlink(missing_ok=True)

        res2 = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        probes = self.read_readiness()
        self.assertTrue(
            any(p['url'] == 'https://127.0.0.1:8457/readeck/api/info' and p['insecure'] for p in probes),
            probes,
        )
        onb = self.read_onboarding()
        self.assertTrue(
            any(o['url'] == 'https://127.0.0.1:8457/readeck/onboarding' and o['insecure'] and not o['follow_redirects'] for o in onb),
            onb,
        )

        # 2. Configure base_url path overriding prefix (without TLS)
        self.config_file.write_text(
            f'''[main]
log_level = "info"
secret_key = "{secret_key}"
data_directory = "{self.data_dir}"

[server]
host = "127.0.0.1"
port = 8457
prefix = "/ignored-prefix"
base_url = "https://bookmarks.example.test/read"

[database]
source = "sqlite3:{self.data_dir}/db.sqlite3"
''',
            encoding='utf-8',
        )
        self.config_file.chmod(0o640)
        (self.root / 'readiness.log').unlink(missing_ok=True)
        (self.root / 'onboarding.log').unlink(missing_ok=True)

        res3 = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
        probes3 = self.read_readiness()
        self.assertTrue(
            any(p['url'] == 'http://127.0.0.1:8457/read/api/info' and not p['insecure'] for p in probes3),
            probes3,
        )
        onb3 = self.read_onboarding()
        self.assertTrue(
            any(o['url'] == 'http://127.0.0.1:8457/read/onboarding' and not o['follow_redirects'] for o in onb3),
            onb3,
        )

    def test_postgres_and_custom_sqlite_do_not_reseed_on_update(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        secret_key = tomllib.loads(self.config_file.read_text(encoding='utf-8'))['main']['secret_key']

        # 1. Switch config to PostgreSQL and remove local db.sqlite3; pre-populate user in mock PG store
        pg_pass = 'PgSecretPass!2026'
        pg_dsn = f'postgres://readeck:{pg_pass}@127.0.0.1:5432/readeck_db?sslmode=require'
        (self.data_dir / 'db.sqlite3').unlink(missing_ok=True)
        (self.root / 'mock-users-db.json').write_text(json.dumps({pg_dsn: ['afadmin']}), encoding='utf-8')
        self.config_file.write_text(
            f'''[main]
log_level = "info"
secret_key = "{secret_key}"
data_directory = "{self.data_dir}"

[server]
host = "127.0.0.1"
port = 8457

[database]
source = "{pg_dsn}"
''',
            encoding='utf-8',
        )
        self.config_file.chmod(0o640)
        (self.root / 'seed-events.log').unlink(missing_ok=True)
        (self.root / 'readeck-env.log').unlink(missing_ok=True)
        (self.root / 'pg.log').unlink(missing_ok=True)

        res_pg = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertEqual(res_pg.returncode, 0, res_pg.stdout + res_pg.stderr)
        self.assertFalse((self.root / 'seed-events.log').exists(), 'Postgres update must NOT reseed existing admin')
        self.assertFalse((self.root / 'readeck-env.log').exists(), 'Normal update must skip readeck user -dry-run')
        pg_events = self.read_pg_log()
        self.assertTrue(any(e['cmd'] == 'pg_dump' and e['pgsslmode'] == 'require' for e in pg_events), pg_events)
        self.assertTrue(any(e['phase'] == 'preflight' and e['pgsslmode'] == 'require' for e in pg_events), pg_events)
        self.assertNoSecretsLeaked(res_pg, [pg_pass, 'SuperSecretAdminPass!2026'])

        # 2. Switch config to custom SQLite path inside data_dir
        custom_db_dir = self.data_dir / 'custom'
        custom_db_dir.mkdir(parents=True, exist_ok=True)
        custom_db = custom_db_dir / 'my-readeck.db'
        custom_db.write_text('readeck-db-v0.24.0:user=afadmin:group=admin:pwhash=orig\n', encoding='utf-8')
        custom_dsn = f'sqlite3:{custom_db}'
        (self.root / 'mock-users-db.json').write_text(json.dumps({custom_dsn: ['afadmin']}), encoding='utf-8')
        self.config_file.write_text(
            f'''[main]
log_level = "info"
secret_key = "{secret_key}"
data_directory = "{self.data_dir}"

[server]
host = "127.0.0.1"
port = 8457

[database]
source = "{custom_dsn}"
''',
            encoding='utf-8',
        )
        self.config_file.chmod(0o640)

        res_custom = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertEqual(res_custom.returncode, 0, res_custom.stdout + res_custom.stderr)
        self.assertFalse((self.root / 'seed-events.log').exists(), 'Custom SQLite update must NOT reseed existing admin')
        self.assertFalse((self.root / 'readeck-env.log').exists(), 'Normal update must skip readeck user -dry-run')
        self.assertIn('pwhash=orig', custom_db.read_text(encoding='utf-8'))

    def test_password_rotation_sources_and_keep_existing_secrets_gating(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual(len((self.root / 'seed-events.log').read_text(encoding='utf-8').splitlines()), 1)

        # 1. Default update does NOT rotate and skips user dry-run probe
        (self.root / 'readeck-env.log').unlink(missing_ok=True)
        res_keep = self.run_script('install', test_state={'TEST_VERSION': '0.24.0'}, AF_PACKAGE_ACTION='update')
        self.assertEqual(res_keep.returncode, 0, res_keep.stdout + res_keep.stderr)
        self.assertEqual(len((self.root / 'seed-events.log').read_text(encoding='utf-8').splitlines()), 1)
        self.assertFalse((self.root / 'readeck-env.log').exists())

        # 2. AF_KEEP_EXISTING_SECRETS truthy variants (1/true/yes/on) block rotation even with AF_CONFIG_PASS
        for truthy in ('1', 'true', 'YES', 'on'):
            with self.subTest(keep=truthy):
                res_blk = self.run_script(
                    'install',
                    test_state={'TEST_VERSION': '0.24.0'},
                    AF_PACKAGE_ACTION='update',
                    AF_KEEP_EXISTING_SECRETS=truthy,
                    AF_CONFIG_PASS='BlockedRotationPass!1',
                )
                self.assertEqual(res_blk.returncode, 0, res_blk.stdout + res_blk.stderr)
                self.assertEqual(len((self.root / 'seed-events.log').read_text(encoding='utf-8').splitlines()), 1)
                self.assertFalse((self.root / 'readeck-env.log').exists())
                self.assertNoSecretsLeaked(res_blk, ['BlockedRotationPass!1'])

        # 3. Rotation via AF_CONFIG_PASS (AF_KEEP_EXISTING_SECRETS unset) passes NO -group and NO -email
        res_cfg = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
            AF_CONFIG_PASS='RotatedViaConfigPass!2',
        )
        self.assertEqual(res_cfg.returncode, 0, res_cfg.stdout + res_cfg.stderr)
        lines = (self.root / 'seed-events.log').read_text(encoding='utf-8').splitlines()
        self.assertEqual(len(lines), 2)
        expected_h2 = hashlib.sha256(b'RotatedViaConfigPass!2').hexdigest()[:12]
        self.assertIn(f'pw_hash={expected_h2}', lines[-1])
        self.assertIn('has_group=False has_email=False', lines[-1])
        self.assertNoSecretsLeaked(res_cfg, ['RotatedViaConfigPass!2'])

        # 4. Rotation via AF_PASS when AF_CONFIG_PASS is unset
        res_afp = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
            AF_PASS='RotatedViaAfPass!3',
        )
        self.assertEqual(res_afp.returncode, 0, res_afp.stdout + res_afp.stderr)
        lines = (self.root / 'seed-events.log').read_text(encoding='utf-8').splitlines()
        self.assertEqual(len(lines), 3)
        expected_h3 = hashlib.sha256(b'RotatedViaAfPass!3').hexdigest()[:12]
        self.assertIn(f'pw_hash={expected_h3}', lines[-1])
        self.assertIn('has_group=False has_email=False', lines[-1])
        self.assertNoSecretsLeaked(res_afp, ['RotatedViaAfPass!3'])

        # 5. Rotation via AF_FORCE_PASSWORD_ROTATION=1 falling back to MASTER_PASS
        res_force = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
            AF_FORCE_PASSWORD_ROTATION='1',
            MASTER_PASS='RotatedViaMasterForce!4',
        )
        self.assertEqual(res_force.returncode, 0, res_force.stdout + res_force.stderr)
        lines = (self.root / 'seed-events.log').read_text(encoding='utf-8').splitlines()
        self.assertEqual(len(lines), 4)
        expected_h4 = hashlib.sha256(b'RotatedViaMasterForce!4').hexdigest()[:12]
        self.assertIn(f'pw_hash={expected_h4}', lines[-1])
        self.assertIn('has_group=False has_email=False', lines[-1])
        self.assertNoSecretsLeaked(res_force, ['RotatedViaMasterForce!4'])

    def test_invalid_username_and_hash_or_whitespace_passwords_rejected(self):
        # Invalid usernames rejected with visible error
        for bad_user, reason in (
            ('ab', 'between 3 and 128'),
            ('a' * 129, 'between 3 and 128'),
            ('bad user', 'whitespace and control'),
            (' afadmin', 'whitespace and control'),
            ('@bad', 'valid email'),
            ('a@b@c', 'valid email'),
        ):
            with self.subTest(user=bad_user):
                res = self.run_script('install', MASTER_USER=bad_user)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(reason, res.stdout + res.stderr)
                self.assertFalse(self.lock_file.exists())
                self.assertNoSecretsLeaked(res, ['SuperSecretAdminPass!2026'])

        # Valid email username is accepted and passes -email
        res_email = self.run_script('install', MASTER_USER='alice@example.com')
        self.assertEqual(res_email.returncode, 0, res_email.stdout + res_email.stderr)
        self.assertIn('user=alice@example.com group=admin email=alice@example.com', (self.root / 'seed-events.log').read_text(encoding='utf-8'))

        # Hash-prefix ($...$) and whitespace-trimmed passwords rejected without leaking secret
        for bad_pw, reason in (
            ('$5$salt$fakehashvalue', 'hash prefix syntax'),
            ('$argon2id$v=19$secret', 'hash prefix syntax'),
            (' leadingSpaceSecret!', 'leading or trailing whitespace'),
            ('trailingSpaceSecret! ', 'leading or trailing whitespace'),
            ('\tTabSecret!', 'control or newline'),
            ('line1\nline2Secret!', 'control or newline'),
        ):
            with self.subTest(pw=bad_pw):
                res = self.run_script(
                    'install',
                    AF_PACKAGE_ACTION='update',
                    AF_CONFIG_PASS=bad_pw,
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(reason, res.stdout + res.stderr)
                self.assertNoSecretsLeaked(res, [bad_pw])

    def test_fresh_already_exists_and_seeding_failure_roll_back(self):
        # 1. Fresh install where user unexpectedly already exists -> FATAL + rollback
        res_exists = self.run_script('install', test_state={'TEST_FORCE_USER_EXISTS': '1'})
        self.assertNotEqual(res_exists.returncode, 0)
        self.assertIn('already exists during a fresh installation', res_exists.stdout + res_exists.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_file.exists())
        self.assertNoSecretsLeaked(res_exists, ['SuperSecretAdminPass!2026'])

        # 2. Fresh install where `readeck user` fails -> rollback
        res_seed_fail = self.run_script('install', test_state={'TEST_SEED_FAIL': '1'})
        self.assertNotEqual(res_seed_fail.returncode, 0)
        self.assertIn('Failed to configure Readeck admin account', res_seed_fail.stdout + res_seed_fail.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_file.exists())
        self.assertNoSecretsLeaked(res_seed_fail, ['SuperSecretAdminPass!2026'])

        # 3. Update where rotation fails -> rolls back version, config, DB + WAL/SHM perms, and restarts service
        res_ok = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        wal = self.data_dir / 'db.sqlite3-wal'
        shm = self.data_dir / 'db.sqlite3-shm'
        wal.write_text('wal-before-update', encoding='utf-8')
        shm.write_text('shm-before-update', encoding='utf-8')
        wal.chmod(0o640)
        shm.chmod(0o640)
        bookmarks_dir = self.data_dir / 'bookmarks'
        bookmarks_dir.mkdir(parents=True, exist_ok=True)
        (bookmarks_dir / 'big-media.bin').write_text('do-not-copy-into-backup', encoding='utf-8')

        res_rot_fail = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_SEED_FAIL': '1'},
            AF_PACKAGE_ACTION='update',
            AF_CONFIG_PASS='FailRotatePass!99',
        )
        self.assertNotEqual(res_rot_fail.returncode, 0)
        self.assertIn('Failed to configure Readeck admin account', res_rot_fail.stdout + res_rot_fail.stderr)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        self.assertEqual(wal.read_text(encoding='utf-8'), 'wal-before-update')
        self.assertEqual(shm.read_text(encoding='utf-8'), 'shm-before-update')
        self.assertEqual(wal.stat().st_mode & 0o777, 0o640)
        self.assertEqual(shm.stat().st_mode & 0o777, 0o640)
        self.assertTrue((self.root / 'svc-af-readeck.running').exists())
        self.assertNoSecretsLeaked(res_rot_fail, ['FailRotatePass!99'])

        # Verify backup is scoped: bookmarks/big-media.bin was NOT copied into .af-backup.*
        for backup_dir in (self.root / 'opt').glob('readeck.af-backup.*'):
            copied = list(backup_dir.rglob('big-media.bin'))
            self.assertEqual(copied, [], f'Whole data dir leaked into backup {backup_dir}')

    def test_symlinked_db_refused_without_chmod_following(self):
        self.data_dir.mkdir(parents=True, exist_ok=True)
        outside_target = self.root / 'outside-secret.txt'
        outside_target.write_text('sensitive', encoding='utf-8')
        outside_target.chmod(0o644)
        (self.data_dir / 'db.sqlite3').symlink_to(outside_target)

        res = self.run_script('install')
        self.assertNotEqual(res.returncode, 0)
        self.assertEqual(outside_target.stat().st_mode & 0o777, 0o644)
        self.assertFalse(self.lock_file.exists())

    def test_downgrade_blocked_unless_explicitly_allowed(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.24.0'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)

        res_blocked = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.23.6'},
            AF_TARGET_VERSION='0.23.6',
        )
        self.assertNotEqual(res_blocked.returncode, 0)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.24.0\n')

        res_allowed = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.23.6'},
            AF_TARGET_VERSION='0.23.6',
            AF_ALLOW_DOWNGRADE='1',
        )
        self.assertEqual(res_allowed.returncode, 0, res_allowed.stdout + res_allowed.stderr)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')

    def test_readiness_failure_on_fresh_install_and_update_rolls_back(self):
        # Fresh install rollback
        res_fresh = self.run_script('install', test_state={'TEST_READINESS_FAIL': '1'})
        self.assertNotEqual(res_fresh.returncode, 0)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_file.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertNoSecretsLeaked(res_fresh, ['SuperSecretAdminPass!2026'])

        # Install 0.23.6 then fail readiness on update to 0.24.0
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        prev_cfg = self.config_file.read_text(encoding='utf-8')
        prev_unit = self.unit_file.read_text(encoding='utf-8')
        prev_bin = self.binary.read_bytes()
        (self.data_dir / 'article.txt').write_text('important', encoding='utf-8')
        (self.root / 'readiness.log').unlink(missing_ok=True)

        res2 = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_READINESS_FAIL': '1'},
            AF_PACKAGE_ACTION='update',
            AF_APP_PORT='8499',
        )
        self.assertNotEqual(res2.returncode, 0)
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8499/api/info' for p in self.read_readiness()))
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        self.assertEqual(self.binary.read_bytes(), prev_bin)
        self.assertEqual(self.config_file.read_text(encoding='utf-8'), prev_cfg)
        self.assertEqual(self.unit_file.read_text(encoding='utf-8'), prev_unit)
        self.assertEqual((self.data_dir / 'article.txt').read_text(encoding='utf-8'), 'important')
        self.assertTrue((self.root / 'svc-af-readeck.running').exists())

    def test_retained_uninstall_explicit_purge_and_single_daemon_reload(self):
        res_inst = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res_inst.returncode, 0, res_inst.stdout + res_inst.stderr)
        res_upd = self.run_script('install', test_state={'TEST_VERSION': '0.24.0'}, AF_PACKAGE_ACTION='update')
        self.assertEqual(res_upd.returncode, 0, res_upd.stdout + res_upd.stderr)
        self.assertTrue(list((self.root / 'opt').glob('readeck.af-backup.*')))
        (self.root / 'var/backups/aetherflow-readeck.test').mkdir()

        saved_cfg = self.config_file.read_text(encoding='utf-8')
        (self.data_dir / 'saved.txt').write_text('keep-across-uninstall', encoding='utf-8')

        # 1. Ordinary uninstall retains data, config, backups, and user, and runs daemon-reload only once
        (self.root / 'commands.log').unlink(missing_ok=True)
        res_rm = self.run_script('remove')
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.unit_file.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertTrue(self.retained_file.is_file())
        self.assertEqual(self.config_file.read_text(encoding='utf-8'), saved_cfg)
        self.assertEqual((self.data_dir / 'saved.txt').read_text(encoding='utf-8'), 'keep-across-uninstall')
        self.assertTrue(list((self.root / 'opt').glob('readeck.af-backup.*')))
        self.assertFalse((self.root / 'purged-accounts.log').exists())
        reload_count = sum(1 for line in self.read_commands().splitlines() if line.strip() == 'systemctl daemon-reload')
        self.assertEqual(reload_count, 1, f'Expected single daemon-reload in remover, got {reload_count}')

        # 2. Explicit DELETE_DATA=true purges data, config, backups, and system user
        res_purge = self.run_script('remove', DELETE_DATA='true')
        self.assertEqual(res_purge.returncode, 0, res_purge.stdout + res_purge.stderr)
        self.assertFalse(self.data_dir.exists())
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.retained_file.exists())
        self.assertFalse(list((self.root / 'opt').glob('readeck.af-backup.*')))
        self.assertFalse(list((self.root / 'var/backups').glob('aetherflow-readeck*')))
        purged = (self.root / 'purged-accounts.log').read_text(encoding='utf-8')
        self.assertIn('userdel readeck', purged)
        self.assertIn('groupdel readeck', purged)

    def test_invalid_port_and_bind_rejected_before_mutation(self):
        for bad_port in ('80', '65536', '8457;id', 'abc'):
            with self.subTest(port=bad_port):
                res = self.run_script('install', AF_APP_PORT=bad_port)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn('AF_APP_PORT must be between 1024 and 65535', res.stdout + res.stderr)
                self.assertFalse((self.root / 'commands.log').exists())

        res_bind = self.run_script('install', AF_BIND_ADDRESS='127.0.0.1;rm -rf /')
        self.assertNotEqual(res_bind.returncode, 0)
        self.assertIn('Invalid AF_BIND_ADDRESS', res_bind.stdout + res_bind.stderr)
        self.assertFalse((self.root / 'commands.log').exists())

    def test_no_tomllib_host_installs_python3_tomli_and_succeeds(self):
        real_python = shutil.which('python3')
        self.assertIsNotNone(real_python)
        no_tomllib_bin = self.root / 'no-tomllib-bin'
        no_tomllib_bin.mkdir(parents=True, exist_ok=True)
        tomli_flag = self.root / '.mock-tomli-installed'
        tomli_used_log = self.root / 'tomli-used.log'

        # Wrapper simulates Ubuntu 22.04 (Python 3.10): tomllib is absent even under -I,
        # and tomli only becomes importable after `apt-get install ... python3-tomli`.
        wrapper = no_tomllib_bin / 'python3'
        wrapper.write_text(
            f'''#!{real_python}
import importlib.abc
import os
import subprocess
import sys
import types

REAL_PYTHON = {real_python!r}

PREAMBLE = """
import importlib.abc, os, sys, types
_real_tomllib = __import__('tomllib')
for _k in list(sys.modules):
    if _k == 'tomllib' or _k.startswith('tomllib.'):
        del sys.modules[_k]

class _BlockTomllib(importlib.abc.MetaPathFinder):
    def find_spec(self, fullname, path, target=None):
        if fullname == 'tomllib' or fullname.startswith('tomllib.'):
            raise ModuleNotFoundError("No module named 'tomllib'")
        return None

sys.meta_path.insert(0, _BlockTomllib())

if os.path.exists({str(tomli_flag)!r}):
    _tomli = types.ModuleType('tomli')
    def _loads(s, *a, **kw):
        assert isinstance(s, str), f'tomli.loads requires str, got {{type(s).__name__}}'
        with open({str(tomli_used_log)!r}, 'a', encoding='utf-8') as _fh:
            _fh.write('loads' + chr(10))
        return _real_tomllib.loads(s, *a, **kw)
    _tomli.loads = _loads
    _tomli.TOMLDecodeError = _real_tomllib.TOMLDecodeError
    sys.modules['tomli'] = _tomli
"""

args = sys.argv[1:]
# Strip -I when launching real python3 internally only if needed; actually keep -I and wrap -c or stdin '-'
filtered = []
i = 0
mode = None
code_arg = None
rest_args = []
while i < len(args):
    a = args[i]
    if a == '-I':
        filtered.append(a)
        i += 1
    elif a == '-c' and i + 1 < len(args):
        mode = 'c'
        code_arg = args[i + 1]
        rest_args = args[i + 2:]
        break
    elif a == '-':
        mode = 'stdin'
        rest_args = args[i + 1:]
        break
    else:
        filtered = args
        break

if mode == 'c':
    wrapped = PREAMBLE + '\\n' + code_arg
    os.execv(REAL_PYTHON, [REAL_PYTHON, *filtered, '-c', wrapped, *rest_args])
elif mode == 'stdin':
    stdin_src = sys.stdin.read()
    combined = PREAMBLE + '\\n' + stdin_src
    res = subprocess.run([REAL_PYTHON, *filtered, '-', *rest_args], input=combined, text=True)
    sys.exit(res.returncode)
else:
    os.execv(REAL_PYTHON, [REAL_PYTHON, *args])
''',
            encoding='utf-8',
        )
        wrapper.chmod(0o755)

        no_tomllib_path = f'{no_tomllib_bin}:{self.base_env["PATH"]}'

        # 1. Fresh install on no-tomllib host installs python3-tomli and validates generated TOML via tomli
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'}, PATH=no_tomllib_path)
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertTrue(tomli_flag.exists(), 'Installer must apt-get install python3-tomli when tomllib is missing')
        self.assertIn('python3-tomli', self.read_commands())
        self.assertTrue(tomli_used_log.is_file() and 'loads' in tomli_used_log.read_text(encoding='utf-8'))

        # 2. Update on no-tomllib host (even when tomli was not preinstalled before apt-get) succeeds
        tomli_flag.unlink(missing_ok=True)
        tomli_used_log.unlink(missing_ok=True)
        res2 = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
            AF_APP_PORT='8488',
            PATH=no_tomllib_path,
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertTrue(tomli_flag.exists())
        self.assertEqual(tomllib.loads(self.config_file.read_text(encoding='utf-8'))['server']['port'], 8488)
        self.assertTrue(tomli_used_log.is_file() and len(tomli_used_log.read_text(encoding='utf-8').splitlines()) >= 3)

    def test_postgres_backup_failure_rollback_and_unsupported_dsn_refusal(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        secret_key = tomllib.loads(self.config_file.read_text(encoding='utf-8'))['main']['secret_key']
        pg_pass = 'TopSecretPgPass!88'
        pg_dsn = f'postgres://readeck:{pg_pass}@127.0.0.1:5432/readeck_prod?sslmode=require'
        (self.data_dir / 'db.sqlite3').unlink(missing_ok=True)
        (self.root / 'mock-users-db.json').write_text(json.dumps({pg_dsn: ['afadmin']}), encoding='utf-8')
        self.config_file.write_text(
            f'''[main]
log_level = "info"
secret_key = "{secret_key}"
data_directory = "{self.data_dir}"

[server]
host = "127.0.0.1"
port = 8457

[database]
source = "{pg_dsn}"
''',
            encoding='utf-8',
        )
        self.config_file.chmod(0o640)

        # 1. pg_dump failure refuses migration and rolls back cleanly before running new binary
        (self.root / 'readeck-env.log').unlink(missing_ok=True)
        (self.root / 'pg.log').unlink(missing_ok=True)
        res_dump_fail = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_PG_DUMP_FAIL': '1'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertNotEqual(res_dump_fail.returncode, 0)
        self.assertIn('Cannot back up configured Readeck PostgreSQL database', res_dump_fail.stdout + res_dump_fail.stderr)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        self.assertTrue((self.root / 'svc-af-readeck.running').exists())
        self.assertFalse((self.root / 'readeck-env.log').exists())
        self.assertNoSecretsLeaked(res_dump_fail, [pg_pass, 'SuperSecretAdminPass!2026'])

        # 2. PostgreSQL recovery preflight failure also refuses migration and rolls back
        (self.root / 'pg.log').unlink(missing_ok=True)
        res_pre_fail = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_PG_PREFLIGHT_FAIL': '1'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertNotEqual(res_pre_fail.returncode, 0)
        self.assertIn('Cannot back up configured Readeck PostgreSQL database', res_pre_fail.stdout + res_pre_fail.stderr)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        self.assertTrue((self.root / 'svc-af-readeck.running').exists())
        self.assertNoSecretsLeaked(res_pre_fail, [pg_pass])

        # 3. Backup succeeds, then readiness fails -> restore_configured_database runs transactionally on rollback
        (self.root / 'pg.log').unlink(missing_ok=True)
        res_rb = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_READINESS_FAIL': '1'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertNotEqual(res_rb.returncode, 0)
        pg_events = self.read_pg_log()
        phases = [e['phase'] for e in pg_events]
        self.assertIn('dump', phases, pg_events)
        self.assertIn('preflight', phases, pg_events)
        self.assertIn('restore', phases, pg_events)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        self.assertTrue((self.root / 'svc-af-readeck.running').exists())
        self.assertNoSecretsLeaked(res_rb, [pg_pass])

        # 4. Unsupported PostgreSQL DSNs (Unix socket and missing password) refused before staging/stopping
        for bad_dsn, reason in (
            ('postgres://readeck:pw@/readeck_prod?host=/var/run/postgresql', 'Unix-socket'),
            ('postgres://readeck@127.0.0.1:5432/readeck_prod', 'without an explicit password'),
        ):
            with self.subTest(dsn=bad_dsn):
                self.config_file.write_text(
                    f'''[main]
secret_key = "{secret_key}"
data_directory = "{self.data_dir}"
[server]
host = "127.0.0.1"
port = 8457
[database]
source = "{bad_dsn}"
''',
                    encoding='utf-8',
                )
                res_bad = self.run_script('install', test_state={'TEST_VERSION': '0.24.0'}, AF_PACKAGE_ACTION='update')
                self.assertNotEqual(res_bad.returncode, 0)
                self.assertIn(reason, res_bad.stdout + res_bad.stderr)
                self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
                self.assertTrue((self.root / 'svc-af-readeck.running').exists())

    def test_no_creds_fresh_install_fails_closed_opt_in_and_onboarding_guard(self):
        # 1. Fresh install with empty MASTER_USER or MASTER_PASS fails closed early
        for overrides in (
            {'MASTER_USER': '', 'MASTER_PASS': 'SuperSecretAdminPass!2026'},
            {'MASTER_USER': 'afadmin', 'MASTER_PASS': ''},
            {'MASTER_USER': None, 'MASTER_PASS': None},
        ):
            with self.subTest(overrides=overrides):
                (self.root / 'commands.log').unlink(missing_ok=True)
                res = self.run_script('install', **overrides)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn('AF_READECK_ALLOW_ONBOARDING=1', res.stdout + res.stderr)
                self.assertFalse((self.root / 'commands.log').exists())
                self.assertFalse(self.lock_file.exists())

        # 2. Even if common.sh synthesizes MASTER_USER/MASTER_PASS at source time without pre-existing .master.creds,
        #    fresh install still fails closed!
        common_sh = self.root / 'opt/AetherFlow/packages/common.sh'
        orig_common = common_sh.read_text(encoding='utf-8')
        try:
            common_sh.write_text(
                orig_common + '\nMASTER_USER="${MASTER_USER:-admin}"\nMASTER_PASS="${MASTER_PASS:-synthesized-pw}"\n',
                encoding='utf-8',
            )
            res_synth = self.run_script('install', MASTER_USER=None, MASTER_PASS=None)
            self.assertNotEqual(res_synth.returncode, 0)
            self.assertIn('AF_READECK_ALLOW_ONBOARDING=1', res_synth.stdout + res_synth.stderr)
            self.assertFalse(self.lock_file.exists())
        finally:
            common_sh.write_text(orig_common, encoding='utf-8')

        # 3. Explicit AF_READECK_ALLOW_ONBOARDING=1 allows fresh install without creds with visible warning
        res_opt = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.23.6'},
            MASTER_USER='',
            MASTER_PASS='',
            AF_READECK_ALLOW_ONBOARDING='1',
        )
        self.assertEqual(res_opt.returncode, 0, res_opt.stdout + res_opt.stderr)
        self.assertIn('AF_READECK_ALLOW_ONBOARDING=1', res_opt.stdout + res_opt.stderr)
        self.assertFalse((self.root / 'seed-events.log').exists())
        self.assertTrue(self.lock_file.is_file())

        # 4. Update over a DB with zero users (onboarding returns HTTP 200 without opt-in) fails and rolls back
        res_onb_fail = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_ONBOARDING_STATUS': '200'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertNotEqual(res_onb_fail.returncode, 0)
        self.assertIn('/onboarding', res_onb_fail.stdout + res_onb_fail.stderr)
        self.assertIn('HTTP 200', res_onb_fail.stdout + res_onb_fail.stderr)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        self.assertTrue((self.root / 'svc-af-readeck.running').exists())

    def test_update_skips_dry_run_early_username_validation_and_rotation_preserves_demoted_group(self):
        # 1. Early username validation rejects < 3 chars BEFORE any external commands on fresh install
        (self.root / 'commands.log').unlink(missing_ok=True)
        res_short = self.run_script('install', MASTER_USER='ab')
        self.assertNotEqual(res_short.returncode, 0)
        self.assertIn('between 3 and 128', res_short.stdout + res_short.stderr)
        self.assertFalse((self.root / 'commands.log').exists())

        # 2. Fresh install succeeds, then demote user in SQLite to group=user with custom email
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        db_file = self.data_dir / 'db.sqlite3'
        db_file.write_text(
            'readeck-db-v0.23.6:user=afadmin:group=user:email=demoted@example.test:pwhash=oldhash\n',
            encoding='utf-8',
        )

        # 3. Update & reinstall without rotation skip dry-run probe completely
        for action in ('update', 'reinstall'):
            with self.subTest(action=action):
                (self.root / 'readeck-env.log').unlink(missing_ok=True)
                res_act = self.run_script(
                    'install',
                    test_state={'TEST_VERSION': '0.24.0' if action == 'update' else '0.23.6'},
                    AF_PACKAGE_ACTION=action,
                    AF_ALLOW_DOWNGRADE='1',
                )
                self.assertEqual(res_act.returncode, 0, res_act.stdout + res_act.stderr)
                self.assertFalse((self.root / 'readeck-env.log').exists(), f'{action} must skip user dry-run')

        # 4. Update with invalid username + rotation rejects early BEFORE stopping service
        (self.root / 'commands.log').unlink(missing_ok=True)
        res_bad_rot = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
            MASTER_USER='xy',
            AF_CONFIG_PASS='ValidNewPass!2026',
        )
        self.assertNotEqual(res_bad_rot.returncode, 0)
        self.assertIn('between 3 and 128', res_bad_rot.stdout + res_bad_rot.stderr)
        self.assertNotIn('systemctl stop', self.read_commands())
        self.assertTrue((self.root / 'svc-af-readeck.running').exists())

        # 5. Rotation on existing demoted user passes ONLY password (no -group, no -email)
        (self.root / 'seed-events.log').unlink(missing_ok=True)
        res_rot = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='update',
            AF_CONFIG_PASS='DemotedUserNewPass!2026',
        )
        self.assertEqual(res_rot.returncode, 0, res_rot.stdout + res_rot.stderr)
        seed_line = (self.root / 'seed-events.log').read_text(encoding='utf-8').strip()
        self.assertIn('has_group=False has_email=False', seed_line)
        self.assertIn('group=user email=demoted@example.test', seed_line)
        db_text = db_file.read_text(encoding='utf-8')
        self.assertIn('group=user:email=demoted@example.test', db_text)
        self.assertNoSecretsLeaked(res_rot, ['DemotedUserNewPass!2026'])

    def test_custom_external_sqlite_custom_data_dir_relative_sqlite_and_rw_paths_quoting(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        secret_key = tomllib.loads(self.config_file.read_text(encoding='utf-8'))['main']['secret_key']

        # 1. Custom main.data_directory outside /var/lib/readeck (with space!) + relative sqlite3: source
        #    Relative sqlite3: must resolve against APP_DATA_DIR (/var/lib/readeck), NOT main.data_directory!
        ext_data_dir = self.root / 'srv/readeck data'
        ext_data_dir.mkdir(parents=True, exist_ok=True)
        rel_db = self.data_dir / 'rel/my.db'
        rel_db.parent.mkdir(parents=True, exist_ok=True)
        rel_db.write_text('readeck-db-v0.23.6:user=afadmin:group=admin:pwhash=relorig\n', encoding='utf-8')
        self.config_file.write_text(
            f'''[main]
log_level = "info"
secret_key = "{secret_key}"
data_directory = "{ext_data_dir}"

[server]
host = "127.0.0.1"
port = 8457

[database]
source = "sqlite3:rel/my.db"
''',
            encoding='utf-8',
        )
        self.config_file.chmod(0o640)

        res_rel = self.run_script('install', test_state={'TEST_VERSION': '0.24.0'}, AF_PACKAGE_ACTION='update')
        self.assertEqual(res_rel.returncode, 0, res_rel.stdout + res_rel.stderr)
        unit_rel = self.unit_file.read_text(encoding='utf-8')
        self.assertIn(f'ReadWritePaths={self.data_dir} "-{ext_data_dir}"', unit_rel)

        # Verify rollback restores relative SQLite DB under APP_DATA_DIR (proving snapshot resolved it against APP_DATA_DIR)
        res_rel_rb = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_READINESS_FAIL': '1'},
            AF_PACKAGE_ACTION='update',
            AF_CONFIG_PASS='MutateThenRollback!1',
        )
        self.assertNotEqual(res_rel_rb.returncode, 0)
        self.assertIn('pwhash=relorig', rel_db.read_text(encoding='utf-8'))

        # 2. Custom external absolute SQLite path outside /var/lib/readeck (with spaces)
        ext_db_dir = self.root / 'srv/ext db'
        ext_db_dir.mkdir(parents=True, exist_ok=True)
        ext_db = ext_db_dir / 'custom.sqlite3'
        ext_db.write_text('readeck-db-v0.24.0:user=afadmin:group=admin:pwhash=extorig\n', encoding='utf-8')
        self.config_file.write_text(
            f'''[main]
log_level = "info"
secret_key = "{secret_key}"
data_directory = "{self.data_dir}"

[server]
host = "127.0.0.1"
port = 8457

[database]
source = "sqlite3:{ext_db}"
''',
            encoding='utf-8',
        )
        self.config_file.chmod(0o640)

        res_ext = self.run_script('install', test_state={'TEST_VERSION': '0.24.0'}, AF_PACKAGE_ACTION='update')
        self.assertEqual(res_ext.returncode, 0, res_ext.stdout + res_ext.stderr)
        unit_ext = self.unit_file.read_text(encoding='utf-8')
        self.assertIn(f'ReadWritePaths={self.data_dir} "-{ext_db_dir}"', unit_ext)

        # Rollback on external SQLite restores the external DB file
        res_ext_rb = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_READINESS_FAIL': '1'},
            AF_PACKAGE_ACTION='update',
            AF_CONFIG_PASS='MutateExtThenRollback!2',
        )
        self.assertNotEqual(res_ext_rb.returncode, 0)
        self.assertIn('pwhash=extorig', ext_db.read_text(encoding='utf-8'))

    def test_install_after_retained_uninstall_keeps_secret_key_and_existing_users(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        orig_secret = tomllib.loads(self.config_file.read_text(encoding='utf-8'))['main']['secret_key']
        orig_db = (self.data_dir / 'db.sqlite3').read_text(encoding='utf-8')

        # Ordinary uninstall retains config & DB, removes lock and writes .readeck.retained
        res_rm = self.run_script('remove')
        self.assertEqual(res_rm.returncode, 0, res_rm.stdout + res_rm.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertTrue(self.retained_file.is_file())
        self.assertTrue(self.config_file.is_file())

        # Re-install with AF_PACKAGE_ACTION=install keeps secret_key and does NOT fail with "already exists"
        (self.root / 'seed-events.log').unlink(missing_ok=True)
        res2 = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0'},
            AF_PACKAGE_ACTION='install',
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        new_secret = tomllib.loads(self.config_file.read_text(encoding='utf-8'))['main']['secret_key']
        self.assertEqual(new_secret, orig_secret)
        self.assertEqual((self.data_dir / 'db.sqlite3').read_text(encoding='utf-8'), orig_db)
        self.assertFalse((self.root / 'seed-events.log').exists())
        self.assertTrue(self.lock_file.is_file())
        self.assertFalse(self.retained_file.exists())

    def test_upstream_dsn_schemes_and_unsafe_custom_dirs_refused_before_mutation(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        secret_key = tomllib.loads(self.config_file.read_text(encoding='utf-8'))['main']['secret_key']
        good_config = self.config_file.read_text(encoding='utf-8')
        cases = (
            (f'data_directory = "{self.data_dir}"', 'postgresql://readeck:pw@127.0.0.1:5432/readeck_prod', "only registers the 'postgres' database driver"),
            (f'data_directory = "{self.data_dir}"', 'sqlite:other.db', "only registers the 'sqlite3' database driver"),
            # The harness rebases the installer's /home/ patterns into the temp root, so use the rebased path
            # (this also keeps the mock readeck from ever touching the real /home).
            (f'data_directory = "{self.root}/home/alice/readeck"', '', 'ProtectHome'),
            (f'data_directory = "{self.data_dir}/../../../usr"', '', "'..' segments are not allowed"),
            ('data_directory = "/etc"', '', 'system or shared directories'),
            (f'data_directory = "{self.data_dir}"', 'sqlite3:/etc/readeck.db', 'system or shared directories'),
            (f'data_directory = "{self.data_dir}"', 'sqlite3:../../etc/x.db', "'..' segments are not allowed"),
        )
        for data_line, dsn, reason in cases:
            with self.subTest(data_line=data_line, dsn=dsn):
                db_section = f'[database]\nsource = "{dsn}"\n' if dsn else ''
                self.config_file.write_text(
                    f'[main]\nsecret_key = "{secret_key}"\n{data_line}\n[server]\nhost = "127.0.0.1"\nport = 8457\n{db_section}',
                    encoding='utf-8',
                )
                (self.root / 'commands.log').unlink(missing_ok=True)
                res = self.run_script('install', test_state={'TEST_VERSION': '0.24.0'}, AF_PACKAGE_ACTION='update')
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(reason, res.stdout + res.stderr + self.read_install_log())
                self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
                self.assertTrue((self.root / 'svc-af-readeck.running').exists())
                commands = (self.root / 'commands.log').read_text(encoding='utf-8') if (self.root / 'commands.log').exists() else ''
                self.assertNotIn('systemctl stop', commands)
        self.config_file.write_text(good_config, encoding='utf-8')

    def test_update_and_reinstall_reseed_admin_when_sqlite_db_missing(self):
        res1 = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        db_file = self.data_dir / 'db.sqlite3'
        for action, version in (('update', '0.24.0'), ('reinstall', '0.24.0')):
            with self.subTest(action=action):
                db_file.unlink()
                (self.root / 'seed-events.log').unlink(missing_ok=True)
                res = self.run_script('install', test_state={'TEST_VERSION': version}, AF_PACKAGE_ACTION=action)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertTrue((self.root / 'seed-events.log').exists(), 'admin must be seeded into the new empty database')
                self.assertIn('user=afadmin', db_file.read_text(encoding='utf-8'))
                self.assertIn('group=admin', db_file.read_text(encoding='utf-8'))
                self.assertTrue(self.lock_file.is_file())

    def test_unused_mock_switches_exercised(self):
        # 1. TEST_DRY_RUN_FAIL on fresh install -> fails with reason and rolls back cleanly
        res_dry = self.run_script('install', test_state={'TEST_DRY_RUN_FAIL': '1'})
        self.assertNotEqual(res_dry.returncode, 0)
        self.assertIn('Failed to query Readeck user state', res_dry.stdout + res_dry.stderr)
        self.assertFalse(self.lock_file.exists())
        self.assertFalse(self.app_dir.exists())
        self.assertFalse(self.config_file.exists())

        # 2. TEST_SHA_MISSING -> fails before staging
        res_sha_miss = self.run_script('install', test_state={'TEST_SHA_MISSING': '1'})
        self.assertNotEqual(res_sha_miss.returncode, 0)
        self.assertIn('Failed to download required SHA-256 checksum', res_sha_miss.stdout + res_sha_miss.stderr)
        self.assertFalse(self.binary.exists())

        # 3. TEST_LATEST_FAIL + TEST_LIST_FAIL -> fails release resolution before staging
        res_list_fail = self.run_script('install', test_state={'TEST_LATEST_FAIL': '1', 'TEST_LIST_FAIL': '1'})
        self.assertNotEqual(res_list_fail.returncode, 0)
        self.assertIn('Unable to resolve a verified Readeck release', res_list_fail.stdout + res_list_fail.stderr)
        self.assertFalse(self.binary.exists())

        # 4. TEST_BAD_SHA256 -> fails checksum verification before staging
        res_bad_sha = self.run_script('install', test_state={'TEST_BAD_SHA256': '0' * 64})
        self.assertNotEqual(res_bad_sha.returncode, 0)
        self.assertIn('Verified download failed', res_bad_sha.stdout + res_bad_sha.stderr)
        self.assertFalse(self.binary.exists())

        # 5. TEST_RESTART_FAIL on update -> fails and rolls back to 0.23.6 and restarts old service
        res_ok = self.run_script('install', test_state={'TEST_VERSION': '0.23.6'})
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        res_restart = self.run_script(
            'install',
            test_state={'TEST_VERSION': '0.24.0', 'TEST_RESTART_FAIL': '1'},
            AF_PACKAGE_ACTION='update',
        )
        self.assertNotEqual(res_restart.returncode, 0)
        self.assertEqual(self.version_file.read_text(encoding='utf-8'), '0.23.6\n')
        self.assertTrue((self.root / 'svc-af-readeck.running').exists())

    def test_default_paths_are_rewritable_without_env_overrides(self):
        # Default paths must be assigned to plain variables before parameter expansion so
        # path-rewriting fixtures (like InstallerFixture.rewrite) isolate them instead of
        # falling through :-/abs/path to real host paths.
        install_src = (ROOT / 'packages/package/install/installpackage-readeck').read_text(encoding='utf-8')
        remove_src = (ROOT / 'packages/package/remove/removepackage-readeck').read_text(encoding='utf-8')
        for forbidden in (
            ':-/var/log/aetherflow',
            ':-/var/lib/aetherflow',
            ':-/var/tmp',
        ):
            self.assertNotIn(forbidden, install_src)
            self.assertNotIn(forbidden, remove_src)


class ReadeckCatalogLifecycleContract(unittest.TestCase):
    assert_catalog_package_lifecycle = matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle
    verify_active_state = matrix.CatalogLifecycleMatrix.verify_active_state
    verify_version_receipts_removed = matrix.CatalogLifecycleMatrix.verify_version_receipts_removed

    def test_catalog_lifecycle_contract(self):
        self.assert_catalog_package_lifecycle('readeck')


if __name__ == '__main__':
    unittest.main()
