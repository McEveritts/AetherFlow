#!/usr/bin/env python3
"""Lifecycle and security regression tests for the native Gokapi marketplace package."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, read_common_sh_source


# Checked-in reference copy of upstream Forceu/Gokapi v2.2.4 SQLite schema
# (internal/configuration/database/provider/sqlite/Sqlite.go createNewDatabase, DatabaseSchemeVersion = 14).
EXPECTED_V14_SCHEMA_SQL = """
CREATE TABLE IF NOT EXISTS "ApiKeys" (
    "Id" TEXT NOT NULL UNIQUE,
    "FriendlyName" TEXT NOT NULL,
    "LastUsed" INTEGER NOT NULL,
    "Permissions" INTEGER NOT NULL DEFAULT 0,
    "Expiry" INTEGER,
    "IsSystemKey" INTEGER,
    "UserId" INTEGER NOT NULL,
    "PublicId" TEXT NOT NULL UNIQUE,
    "UploadRequestId" TEXT NOT NULL,
    PRIMARY KEY("Id")
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS "E2EConfig" (
    "id" INTEGER NOT NULL UNIQUE,
    "Config" BLOB NOT NULL,
    "UserId" INTEGER NOT NULL UNIQUE,
    PRIMARY KEY("id" AUTOINCREMENT)
);
CREATE TABLE IF NOT EXISTS "FileMetaData" (
    "Id" TEXT NOT NULL UNIQUE,
    "Name" TEXT NOT NULL,
    "Size" TEXT NOT NULL,
    "SHA1" TEXT NOT NULL,
    "ExpireAt" INTEGER NOT NULL,
    "SizeBytes" INTEGER NOT NULL,
    "DownloadsRemaining" INTEGER NOT NULL,
    "DownloadCount" INTEGER NOT NULL,
    "PasswordHash" TEXT NOT NULL,
    "HotlinkId" TEXT NOT NULL,
    "ContentType" TEXT NOT NULL,
    "AwsBucket" TEXT NOT NULL,
    "Encryption" BLOB NOT NULL,
    "UnlimitedDownloads" INTEGER NOT NULL,
    "UnlimitedTime" INTEGER NOT NULL,
    "UserId" INTEGER NOT NULL,
    "UploadDate" INTEGER NOT NULL,
    "PendingDeletion" INTEGER NOT NULL,
    "UploadRequestId" TEXT NOT NULL,
    PRIMARY KEY("Id")
);
CREATE TABLE IF NOT EXISTS "Hotlinks" (
    "Id" TEXT NOT NULL UNIQUE,
    "FileId" TEXT NOT NULL UNIQUE,
    PRIMARY KEY("Id")
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS "Sessions" (
    "Id" TEXT NOT NULL UNIQUE,
    "RenewAt" INTEGER NOT NULL,
    "ValidUntil" INTEGER NOT NULL,
    "UserId" INTEGER NOT NULL,
    PRIMARY KEY("Id")
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS "Users" (
    "Id" INTEGER NOT NULL UNIQUE,
    "Name" TEXT NOT NULL UNIQUE,
    "Password" TEXT,
    "Permissions" INTEGER NOT NULL,
    "Userlevel" INTEGER NOT NULL,
    "LastOnline" INTEGER NOT NULL DEFAULT 0,
    "ResetPassword" INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY("Id" AUTOINCREMENT)
);
CREATE TABLE IF NOT EXISTS "UploadRequests" (
    "id" TEXT NOT NULL UNIQUE,
    "name" TEXT,
    "userid" INTEGER NOT NULL,
    "expiry" INTEGER NOT NULL,
    "maxFiles" INTEGER NOT NULL,
    "maxSize" INTEGER NOT NULL,
    "creation" INTEGER NOT NULL,
    "apiKey" TEXT NOT NULL UNIQUE,
    "note" TEXT NOT NULL,
    PRIMARY KEY("id")
);
CREATE TABLE IF NOT EXISTS "Statistics" (
    "id" INTEGER NOT NULL,
    "type" INTEGER NOT NULL UNIQUE,
    "value" INTEGER,
    PRIMARY KEY("id" AUTOINCREMENT)
);
"""


MOCK_HOST_CMD = r'''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import subprocess
import sys
import time

DEFAULT_ROOT = '__TEST_ROOT__'
root = Path(os.environ.get('TEST_ROOT') or DEFAULT_ROOT)
env_file = root / '.af-test-env.json'
snap = json.loads(env_file.read_text()) if env_file.exists() else {}


def cfg(key, default=''):
    return os.environ.get(key, snap.get(key, default))


def version_tuple(v):
    parts = v.lstrip('vV').split('-')[0].split('.')
    return tuple(int(p) for p in parts[:3])


command = Path(sys.argv[0]).name
args = sys.argv[1:]
failure = cfg('TEST_FAILURE', '')
version = cfg('TEST_VERSION', '2.2.4')
arch = cfg('TEST_ARCH', 'amd64')
goarch = {
    'amd64': 'amd64',
    'arm64': 'arm64',
    'armhf': 'arm',
    'i386': '386',
    'riscv64': 'riscv64',
}.get(arch, 'amd64')

with (root / 'commands.jsonl').open('a') as log:
    log.write(json.dumps({
        'cmd': command,
        'args': args,
        'has_release_json_env': 'RELEASE_JSON' in os.environ,
    }) + '\n')

if command in ('apt-get', 'chown', 'useradd', 'usermod', 'userdel', 'groupdel'):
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
            print(f'{args[1]}:x:999:999::/var/lib/gokapi:/usr/sbin/nologin')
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
        if failure == 'stop':
            sys.exit(1)
        race_hook = cfg('TEST_STOP_RACE_HOOK', '')
        race_marker = root / '.af-stop-race-fired'
        if race_hook and not race_marker.exists():
            race_marker.touch()
            race_target = Path(cfg('TEST_RACE_TARGET', ''))
            if race_hook == 'symlink_data':
                data_dir = root / 'var/lib/gokapi/data'
                if data_dir.is_dir() and not data_dir.is_symlink():
                    shutil.rmtree(data_dir)
                data_dir.symlink_to(race_target)
            elif race_hook == 'symlink_config':
                cfg_dir = root / 'var/lib/gokapi/config'
                if cfg_dir.is_dir() and not cfg_dir.is_symlink():
                    shutil.rmtree(cfg_dir)
                cfg_dir.symlink_to(race_target)
            elif race_hook == 'unconfined_datadir':
                cfg_path = root / 'var/lib/gokapi/config/config.json'
                doc = json.loads(cfg_path.read_text())
                doc['DataDir'] = str(root / 'etc')
                cfg_path.write_text(json.dumps(doc, indent=2) + '\n')
            elif race_hook == 'unconfined_dburl':
                cfg_path = root / 'var/lib/gokapi/config/config.json'
                doc = json.loads(cfg_path.read_text())
                doc['DatabaseUrl'] = f'sqlite://{root}/etc/evil.sqlite'
                cfg_path.write_text(json.dumps(doc, indent=2) + '\n')
            elif race_hook in ('truncate_config', 'whitespace_config'):
                cfg_path = root / 'var/lib/gokapi/config/config.json'
                cfg_path.write_text('' if race_hook == 'truncate_config' else '   \n\t  \n')
            elif race_hook in ('hardlink_sqlite', 'hardlink_wal', 'hardlink_shm', 'hardlink_journal'):
                suffix = {
                    'hardlink_sqlite': '',
                    'hardlink_wal': '-wal',
                    'hardlink_shm': '-shm',
                    'hardlink_journal': '-journal',
                }[race_hook]
                db_target = root / f'var/lib/gokapi/data/gokapi.sqlite{suffix}'
                db_target.unlink(missing_ok=True)
                os.link(race_target, db_target)
            elif race_hook == 'auth_method_1_to_0':
                cfg_path = root / 'var/lib/gokapi/config/config.json'
                doc = json.loads(cfg_path.read_text())
                doc.setdefault('Authentication', {})['Method'] = 0
                cfg_path.write_text(json.dumps(doc, indent=2) + '\n')
            elif race_hook == 'auth_method_0_to_1':
                cfg_path = root / 'var/lib/gokapi/config/config.json'
                doc = json.loads(cfg_path.read_text())
                doc.setdefault('Authentication', {})['Method'] = 1
                cfg_path.write_text(json.dumps(doc, indent=2) + '\n')
            elif race_hook == 'delete_sqlite':
                (root / 'var/lib/gokapi/data/gokapi.sqlite').unlink(missing_ok=True)
            elif race_hook == 'empty_dburl':
                cfg_path = root / 'var/lib/gokapi/config/config.json'
                doc = json.loads(cfg_path.read_text())
                doc['DatabaseUrl'] = ''
                cfg_path.write_text(json.dumps(doc, indent=2) + '\n')
            elif race_hook == 'insert_user_during_stop':
                db_path = root / 'var/lib/gokapi/data/gokapi.sqlite'
                conn = sqlite3.connect(db_path)
                conn.execute(
                    "INSERT INTO Users (Name, Password, Permissions, Userlevel, LastOnline, ResetPassword) "
                    "VALUES ('raceuser', 'racehash', 511, 0, 0, 0)"
                )
                conn.commit()
                conn.close()
            elif race_hook == 'add_trigger_during_stop':
                db_path = root / 'var/lib/gokapi/data/gokapi.sqlite'
                conn = sqlite3.connect(db_path)
                conn.execute(
                    "CREATE TRIGGER evil_stop_trig AFTER INSERT ON Users BEGIN SELECT 1; END;"
                )
                conn.commit()
                conn.close()
        active_file.unlink(missing_ok=True)
    elif sub in ('start', 'restart'):
        if sub == 'restart' and failure == 'restart':
            sys.exit(1)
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

    # Readiness & setup-mode probes (local HTTP listener)
    if '127.0.0.1' in url or '[::1]' in url or (url.startswith('http://') and ('/login' in url or '/setup/start' in url)):
        lock_existed = (root / 'install/.gokapi.lock').exists()
        with (root / 'readiness-probes.jsonl').open('a') as f:
            f.write(json.dumps({'url': url, 'lock_existed': lock_existed}) + '\n')
        if failure == 'readiness':
            sys.exit(22)
        if not (root / 'systemd-state/af-gokapi.active').exists():
            sys.exit(7)
        setup_mode = cfg('TEST_SETUP_MODE', '')
        bare_path = '/' + url.split('://', 1)[1].split('/', 1)[1].split('?', 1)[0] if '/' in url.split('://', 1)[1] else '/'
        if bare_path == '/setup/start':
            status = '200' if setup_mode in ('setup_open', 'full_setup') else '404'
            if write_out == '%{http_code}':
                print(status)
                sys.exit(0)
            if status != '200':
                sys.exit(22)
            print('<html><body><h1>Gokapi Setup</h1></body></html>')
            sys.exit(0)
        if write_out == '%{http_code}':
            print('200')
        elif setup_mode in ('maintenance', 'full_setup'):
            print('Server is in maintenance mode, please try again in a few minutes.')
        else:
            print('<!doctype html><html lang="en"><body><h1 class="card-title">Login</h1><form method="post" action="./login"></form></body></html>')
        sys.exit(0)

    # github_latest_tag redirect probe
    if url == 'https://github.com/Forceu/Gokapi/releases/latest' and '%{url_effective}' in write_out:
        print(f'https://github.com/Forceu/Gokapi/releases/tag/v{version}')
        sys.exit(0)

    # GitHub Releases List API (paginated)
    if url.startswith('https://api.github.com/repos/Forceu/Gokapi/releases?'):
        list_err = cfg('TEST_RELEASES_LIST_ERROR', '')
        if list_err == '403':
            sys.stderr.write('curl: (22) The requested URL returned error: 403 rate limit exceeded\n')
            sys.exit(22)
        if list_err == 'json_error':
            print(json.dumps({'message': 'API rate limit exceeded for 203.0.113.1'}))
            sys.exit(0)
        if list_err == 'hang_until_signal':
            (root / '.af-api-curl-started').touch()
            time.sleep(30)
            sys.exit(22)
        list_file = cfg('TEST_RELEASES_LIST_FILE', '')
        if not list_file or not Path(list_file).is_file():
            print('[]')
            sys.exit(0)
        from urllib.parse import parse_qs, urlparse
        qs = parse_qs(urlparse(url).query)
        page = int(qs.get('page', ['1'])[0])
        per_page = int(qs.get('per_page', ['100'])[0])
        all_releases = json.loads(Path(list_file).read_text())
        start = (page - 1) * per_page
        print(json.dumps(all_releases[start:start + per_page]))
        sys.exit(0)

    # GitHub Releases API (single release)
    if url.startswith('https://api.github.com/repos/Forceu/Gokapi/releases/'):
        if cfg('TEST_RELEASE_JSON_EMPTY', '') == '1':
            sys.exit(22)
        tag = f'v{version}'
        if '/releases/tags/' in url:
            tag = url.rsplit('/releases/tags/', 1)[1].split('?', 1)[0]
        clean_ver = tag[1:] if tag.startswith(('v', 'V')) else tag
        if version_tuple(clean_ver) < (2, 2, 4):
            asset_name = f'gokapi-linux_{goarch}.zip'
            cli_asset_name = f'gokapi-cli-linux_{goarch}.zip'
        else:
            asset_name = f'gokapi-{clean_ver}_linux-{goarch}.zip'
            cli_asset_name = f'gokapi-cli-1.1.3_linux-{goarch}.zip'
        archive_path = root / f'releases/{clean_ver}/{asset_name}'
        if not archive_path.is_file():
            archive_path = root / f'releases/{asset_name}'
        if not archive_path.is_file():
            archive_path = root / 'releases/release.zip'
        digest_mode = cfg('TEST_DIGEST_MODE', 'release_json')
        digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
        asset = {
            'name': asset_name,
            'browser_download_url': f'https://github.com/Forceu/Gokapi/releases/download/{tag}/{asset_name}',
        }
        cli_asset = {
            'name': cli_asset_name,
            'browser_download_url': f'https://github.com/Forceu/Gokapi/releases/download/{tag}/{cli_asset_name}',
            'digest': 'sha256:' + ('a' * 64),
        }
        if digest_mode == 'release_json':
            asset['digest'] = 'sha256:' + digest
        elif digest_mode == 'bad_release_json':
            asset['digest'] = 'sha256:' + ('0' * 64)
        assets_list = [cli_asset, asset]
        if cfg('TEST_MIXED_DIGEST_ASSETS', '') == '1':
            legacy_name = f'gokapi-linux_{goarch}.zip'
            legacy_path = root / f'releases/{clean_ver}/{legacy_name}'
            legacy_digest = hashlib.sha256(legacy_path.read_bytes()).hexdigest()
            asset.pop('digest', None)
            assets_list.append({
                'name': legacy_name,
                'browser_download_url': f'https://github.com/Forceu/Gokapi/releases/download/{tag}/{legacy_name}',
                'digest': 'sha256:' + legacy_digest,
            })
        # Real GitHub metadata contains JSON false/null; keep them so a program/data stdin collision
        # (python executing the JSON) cannot pass silently.
        payload = {'tag_name': tag, 'draft': False, 'prerelease': False, 'author': None, 'assets': assets_list}
        pad_bytes = int(cfg('TEST_RELEASE_PAD_BYTES', '0') or '0')
        if pad_bytes > 0:
            payload['body'] = 'A' * pad_bytes
        print(json.dumps(payload))
        sys.exit(0)

    # Download targets
    if target and target != '/dev/null':
        bare = url.split('?', 1)[0]
        fname = bare.rsplit('/', 1)[-1]
        tag_part = ''
        if '/releases/download/' in bare:
            tag_part = bare.split('/releases/download/', 1)[1].split('/', 1)[0].lstrip('vV')
        digest_mode = cfg('TEST_DIGEST_MODE', 'release_json')
        if bare.endswith('.sha256'):
            if digest_mode == 'bad_sidecar_sha256':
                Path(target).parent.mkdir(parents=True, exist_ok=True)
                Path(target).write_text(('f' * 64) + '\n')
                sys.exit(0)
            sys.exit(22)
        if bare.endswith('.sha256sum') or fname in ('checksums.txt', 'sha256sums.txt', 'SHA256SUMS', 'SHA256SUMS.txt'):
            sys.exit(22)
        if failure == 'download':
            sys.exit(22)
        archive_path = root / f'releases/{tag_part}/{fname}' if tag_part else root / f'releases/{fname}'
        if not archive_path.is_file():
            archive_path = root / f'releases/{fname}'
        if not archive_path.is_file():
            archive_path = root / 'releases/release.zip'
        Path(target).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(archive_path, target)
        dl_race = cfg('TEST_PRE_STOP_RACE_HOOK', '')
        dl_marker = root / '.af-pre-stop-race-fired'
        if dl_race and not dl_marker.exists():
            dl_marker.touch()
            race_target = Path(cfg('TEST_RACE_TARGET', ''))
            if dl_race == 'symlink_data':
                data_dir = root / 'var/lib/gokapi/data'
                if data_dir.is_dir() and not data_dir.is_symlink():
                    shutil.rmtree(data_dir)
                data_dir.symlink_to(race_target)
            elif dl_race == 'symlink_config':
                cfg_dir = root / 'var/lib/gokapi/config'
                if cfg_dir.is_dir() and not cfg_dir.is_symlink():
                    shutil.rmtree(cfg_dir)
                cfg_dir.symlink_to(race_target)
        sys.exit(0)
    sys.exit(22)
else:
    raise RuntimeError(f'Unexpected mock command: {command} {args}')
'''


MOCK_GOKAPI_BIN = r'''#!/usr/bin/python3
import sys

VERSION = '__BIN_VERSION__'
if any(a in ('--version', '-v') for a in sys.argv[1:]):
    print(f'Gokapi v{VERSION}')
    sys.exit(0)
sys.exit(0)
'''


_COMMON_HELPERS_CACHE = None


def _load_common_helpers():
    global _COMMON_HELPERS_CACHE
    if _COMMON_HELPERS_CACHE is None:
        source = read_common_sh_source()
        names = re.findall(r'(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$', source)
        _COMMON_HELPERS_CACHE = common_functions(*(n for n in names if n != 'seed_jellyfin_master_user'))
    return _COMMON_HELPERS_CACHE


class GokapiFixture:
    """Isolated temp-root fixture using real AetherFlow common.sh helpers and mocked host commands."""

    def __init__(self):
        self.temp = tempfile.TemporaryDirectory(prefix='af-gokapi-test-', dir='/var/tmp')
        self.root = Path(self.temp.name)
        for rel in (
            'mock-bin', 'opt/AetherFlow/packages', 'etc/systemd/system',
            'var/log/aetherflow', 'var/lib', 'var/backups', 'var/tmp', 'usr/local/bin',
            'install', 'tmp', 'releases', 'users', 'systemd-state',
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)
        # Pin 0755 so the scratch-root ancestor check (no group/world-writable ancestors) does not
        # depend on the host umask (a 0002 umask would otherwise make these group-writable).
        for rel in ('tmp', 'var', 'var/tmp'):
            (self.root / rel).chmod(0o755)

        rendered_host = (
            MOCK_HOST_CMD
            .replace('__TEST_ROOT__', str(self.root))
            .replace('__TESTS_DIR__', str(ROOT / 'tests'))
        )
        for name in (
            'apt-get', 'chown', 'useradd', 'usermod', 'userdel', 'groupdel',
            'id', 'getent', 'dpkg', 'install', 'systemctl', 'curl',
        ):
            p = self.root / 'mock-bin' / name
            p.write_text(rendered_host)
            p.chmod(0o755)
        py_wrapper = self.root / 'mock-bin' / 'python3'
        py_wrapper.write_text(f'#!/bin/sh\nexec "{sys.executable}" "$@"\n')
        py_wrapper.chmod(0o755)
        sleep_wrapper = self.root / 'mock-bin' / 'sleep'
        sleep_wrapper.write_text('#!/bin/sh\nexit 0\n')
        sleep_wrapper.chmod(0o755)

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

        self.build_release('2.2.4', goarch='amd64')
        self.build_release('2.2.3', goarch='amd64')

    def close(self):
        self.temp.cleanup()

    def rewrite(self, text):
        prefixes = (
            '/usr/local', '/usr/bin', '/usr/sbin', '/usr/share', '/usr/lib',
            '/opt', '/var', '/etc', '/srv', '/mnt', '/install', '/tmp', '/run', '/home', '/root',
        )
        pattern = re.compile(r'(?<![\w/.-])(' + '|'.join(re.escape(p) for p in prefixes) + r')(?=/|[^\w.-]|$)')
        return pattern.sub(lambda m: str(self.root) + m.group(0), text)

    @staticmethod
    def _ver_tuple(version):
        parts = version.lstrip('vV').split('-')[0].split('.')
        return tuple(int(p) for p in parts[:3])

    def build_release(self, version, goarch='amd64', wrapped=False, extra_entries=None, force_legacy=None):
        legacy = (self._ver_tuple(version) < (2, 2, 4)) if force_legacy is None else bool(force_legacy)
        if legacy:
            asset_name = f'gokapi-linux_{goarch}.zip'
            bin_name = f'gokapi-linux_{goarch}'
        else:
            asset_name = f'gokapi-{version}_linux-{goarch}.zip'
            bin_name = f'gokapi-{version}_linux-{goarch}/gokapi' if wrapped else 'gokapi'
        bin_src = MOCK_GOKAPI_BIN.replace('__BIN_VERSION__', version).encode('utf-8')
        zip_path = self.root / 'releases' / version / asset_name
        zip_path.parent.mkdir(parents=True, exist_ok=True)
        with zipfile.ZipFile(zip_path, 'w', compression=zipfile.ZIP_DEFLATED) as zf:
            zi = zipfile.ZipInfo(bin_name)
            zi.external_attr = 0o100755 << 16
            zf.writestr(zi, bin_src)
            if extra_entries:
                for name, payload in extra_entries.items():
                    zf.writestr(name, payload)
        return zip_path

    def make_release_entry(self, version, goarch='amd64', draft=False, prerelease=False, digest_override=None, include_asset=True):
        tag = f'v{version}'
        legacy = self._ver_tuple(version) < (2, 2, 4)
        asset_name = f'gokapi-linux_{goarch}.zip' if legacy else f'gokapi-{version}_linux-{goarch}.zip'
        assets = []
        if include_asset:
            zip_path = self.root / 'releases' / version / asset_name
            if not zip_path.is_file():
                zip_path = self.build_release(version, goarch=goarch)
            digest = digest_override if digest_override is not None else ('sha256:' + hashlib.sha256(zip_path.read_bytes()).hexdigest())
            asset = {
                'name': asset_name,
                'browser_download_url': f'https://github.com/Forceu/Gokapi/releases/download/{tag}/{asset_name}',
            }
            if digest:
                asset['digest'] = digest
            assets.append(asset)
        return {
            'tag_name': tag,
            'draft': draft,
            'prerelease': prerelease,
            'assets': assets,
        }

    def run(self, action='install', **env_overrides):
        if action in ('remove', 'uninstall'):
            src = (ROOT / 'packages/package/remove/removepackage-gokapi').read_text()
            script_path = self.root / 'packages/package/remove/removepackage-gokapi'
        else:
            src = (ROOT / 'packages/package/install/installpackage-gokapi').read_text()
            script_path = self.root / 'packages/package/install/installpackage-gokapi'
        script_path.parent.mkdir(parents=True, exist_ok=True)
        script_path.write_text(self.rewrite(src))
        script_path.chmod(0o755)

        env = {
            **os.environ,
            'PATH': f"{self.root / 'mock-bin'}:/usr/bin:/bin",
            'TEST_ROOT': str(self.root),
            'TEST_VERSION': '2.2.4',
            'TEST_ARCH': 'amd64',
            'TEST_BASE_DOMAIN': 'example.test',
            'TEST_DIGEST_MODE': 'release_json',
            'TEST_FAILURE': '',
            'TEST_SETUP_MODE': '',
            'TEST_RELEASE_PAD_BYTES': '0',
            'TEST_STOP_RACE_HOOK': '',
            'TEST_PRE_STOP_RACE_HOOK': '',
            'TEST_RACE_TARGET': '',
            'TEST_RELEASES_LIST_FILE': '',
            'TEST_RELEASES_LIST_ERROR': '',
            'TEST_RELEASE_JSON_EMPTY': '',
            'TEST_MIXED_DIGEST_ASSETS': '',
            'MASTER_USER': 'AdminUser',
            'MASTER_PASS': 'initial-master-secret-123',
            'AF_PACKAGE_ACTION': action,
            'AF_KEEP_EXISTING_SECRETS': '1' if action in ('update', 'reinstall') else '0',
            'AF_CONFIG_PASS': '',
            'AF_CONFIG_USER': '',
            'AF_APP_PORT': '8401',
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

    def read_config(self):
        return json.loads((self.root / 'var/lib/gokapi/config/config.json').read_text())

    def read_users(self, db_path=None):
        db = db_path or (self.root / 'var/lib/gokapi/data/gokapi.sqlite')
        conn = sqlite3.connect(db)
        try:
            rows = conn.execute(
                'SELECT Id, Name, Password, Permissions, Userlevel, ResetPassword FROM Users ORDER BY Id'
            ).fetchall()
            return rows
        finally:
            conn.close()

    def read_commands(self):
        path = self.root / 'commands.jsonl'
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


@unittest.skipUnless(os.name == 'posix' and shutil.which('bash'), 'Requires Linux Bash')
class GokapiInstallerTests(unittest.TestCase):
    def setUp(self):
        self.fx = GokapiFixture()
        self.addCleanup(self.fx.close)

    def test_fresh_install_full_config_sqlite_seed_hardening_and_lock_after_readiness(self):
        res = self.fx.run('install', AF_APP_PORT='8409')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

        # Progress milestones 0..100
        self.assertIn('[PROGRESS:10]', res.stdout)
        self.assertIn('[PROGRESS:100]', res.stdout)

        # Binary and version receipt
        binary = self.fx.root / 'opt/gokapi/gokapi'
        self.assertTrue(binary.is_file())
        self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')

        # Environment file contents & mode 0600
        env_file = self.fx.root / 'etc/gokapi/gokapi.env'
        self.assertTrue(env_file.is_file())
        self.assertEqual(env_file.stat().st_mode & 0o777, 0o600)
        env_text = env_file.read_text()
        self.assertIn(f'GOKAPI_CONFIG_DIR={self.fx.root}/var/lib/gokapi/config', env_text)
        self.assertIn(f'GOKAPI_DATA_DIR={self.fx.root}/var/lib/gokapi/data', env_text)
        self.assertIn('GOKAPI_PORT=8409', env_text)
        self.assertIn('GOKAPI_TRUSTED_PROXIES=127.0.0.1,::1', env_text)
        self.assertIn('GOKAPI_DISABLE_DOCKER_TRUSTED_PROXY=true', env_text)
        self.assertIn('GOKAPI_LOG_STDOUT=true', env_text)
        self.assertNotIn('GOKAPI_CONFIG_FILE=', env_text)

        # Pre-seeded config.json (bypasses setup wizard) & mode 0600
        cfg_file = self.fx.root / 'var/lib/gokapi/config/config.json'
        self.assertTrue(cfg_file.is_file())
        self.assertEqual(cfg_file.stat().st_mode & 0o777, 0o600)
        cfg = self.fx.read_config()
        self.assertEqual(cfg['Port'], '127.0.0.1:8409')
        self.assertEqual(cfg['ServerUrl'], 'https://gokapi.example.test/')
        self.assertEqual(cfg['RedirectUrl'], './login')
        self.assertEqual(cfg['DataDir'], f'{self.fx.root}/var/lib/gokapi/data')
        self.assertEqual(cfg['DatabaseUrl'], f'sqlite://{self.fx.root}/var/lib/gokapi/data/gokapi.sqlite')
        self.assertEqual(cfg['ConfigVersion'], 22)
        self.assertEqual(cfg['Authentication']['Method'], 0)
        self.assertEqual(cfg['Authentication']['Username'], 'adminuser')
        self.assertGreaterEqual(len(cfg['Authentication']['SaltAdmin']), 30)
        self.assertGreaterEqual(len(cfg['Authentication']['SaltFiles']), 30)
        self.assertNotIn('0.0.0.0', cfg_file.read_text())

        # Pre-seeded SQLite v14 DB & mode 0600 with SHA1(password + SaltAdmin)
        db_file = self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite'
        self.assertTrue(db_file.is_file())
        self.assertEqual(db_file.stat().st_mode & 0o777, 0o600)
        conn = sqlite3.connect(db_file)
        try:
            self.assertEqual(conn.execute('PRAGMA user_version;').fetchone()[0], 14)
            tables = {r[0] for r in conn.execute("SELECT name FROM sqlite_master WHERE type='table'").fetchall()}
            for expected_table in (
                'ApiKeys', 'E2EConfig', 'FileMetaData', 'Hotlinks',
                'Sessions', 'Users', 'UploadRequests', 'Statistics',
            ):
                self.assertIn(expected_table, tables)
        finally:
            conn.close()

        expected_hash = hashlib.sha1(
            ('initial-master-secret-123' + cfg['Authentication']['SaltAdmin']).encode('utf-8')
        ).hexdigest()
        users = self.fx.read_users()
        self.assertEqual(len(users), 1)
        self.assertEqual(users[0][1:], ('adminuser', expected_hash, 511, 0, 0))

        # Secret NEVER leaked in stdout, stderr, commands, config.json, or env
        self.assertNotIn('initial-master-secret-123', res.stdout + res.stderr)
        self.assertNotIn('initial-master-secret-123', (self.fx.root / 'commands.jsonl').read_text())
        self.assertNotIn('initial-master-secret-123', cfg_file.read_text())
        self.assertNotIn('initial-master-secret-123', env_text)

        # Hardened systemd unit with ExecStartPre and fixed WorkingDirectory + ReadWritePaths
        unit = self.fx.root / 'etc/systemd/system/af-gokapi.service'
        unit_text = unit.read_text()
        self.assertIn('User=gokapi', unit_text)
        self.assertIn('Group=gokapi', unit_text)
        self.assertIn(f'WorkingDirectory={self.fx.root}/var/lib/gokapi', unit_text)
        self.assertIn(f'EnvironmentFile={self.fx.root}/etc/gokapi/gokapi.env', unit_text)
        self.assertIn(
            f'ExecStartPre={self.fx.root}/usr/bin/test -s {self.fx.root}/var/lib/gokapi/config/config.json',
            unit_text,
        )
        self.assertIn(f'ExecStart={self.fx.root}/opt/gokapi/gokapi', unit_text)
        self.assertIn('UMask=0077', unit_text)
        self.assertIn('NoNewPrivileges=yes', unit_text)
        self.assertIn('ProtectSystem=strict', unit_text)
        self.assertIn('ProtectHome=true', unit_text)
        self.assertIn('PrivateTmp=yes', unit_text)
        self.assertIn(f'ReadWritePaths={self.fx.root}/var/lib/gokapi\n', unit_text)
        self.assertIn(f'ReadOnlyPaths={self.fx.root}/opt/gokapi\n', unit_text)

        # Directory modes (0750) and file modes (0600) after fresh install
        for d_rel in ('var/lib/gokapi', 'var/lib/gokapi/config', 'var/lib/gokapi/data', 'etc/gokapi'):
            self.assertEqual((self.fx.root / d_rel).stat().st_mode & 0o777, 0o750, d_rel)
        for f_rel in (
            'var/lib/gokapi/config/config.json',
            'var/lib/gokapi/data/gokapi.sqlite',
            'etc/gokapi/gokapi.env',
            'etc/gokapi/.af-managed-server-url',
        ):
            self.assertEqual((self.fx.root / f_rel).stat().st_mode & 0o777, 0o600, f_rel)

        # Readiness checked at /login and /setup/start BEFORE lock written
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8409/login' and not p['lock_existed'] for p in probes))
        self.assertTrue(any(p['url'] == 'http://127.0.0.1:8409/setup/start' and not p['lock_existed'] for p in probes))
        self.assertTrue((self.fx.root / 'install/.gokapi.lock').exists())

    def test_fresh_install_without_base_domain_uses_loopback_server_url(self):
        res = self.fx.run('install', TEST_BASE_DOMAIN='')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cfg = self.fx.read_config()
        self.assertEqual(cfg['Port'], '127.0.0.1:8401')
        self.assertEqual(cfg['ServerUrl'], 'http://127.0.0.1:8401/')
        self.assertEqual(cfg['RedirectUrl'], './login')

    def test_server_url_and_redirect_url_reconciliation(self):
        marker = self.fx.root / 'etc/gokapi/.af-managed-server-url'

        # 1. Fresh install with no base domain -> loopback ServerUrl + relative RedirectUrl + marker recorded
        r1 = self.fx.run('install', TEST_BASE_DOMAIN='', AF_APP_PORT='8401')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual(self.fx.read_config()['ServerUrl'], 'http://127.0.0.1:8401/')
        self.assertEqual(self.fx.read_config()['RedirectUrl'], './login')
        self.assertEqual(marker.read_text().strip(), 'http://127.0.0.1:8401/')
        self.assertEqual(marker.stat().st_mode & 0o777, 0o600)

        # 2. Update once base domain is configured -> ServerUrl reconciled from loopback to https://gokapi.<domain>/
        r2 = self.fx.run('update', TEST_BASE_DOMAIN='example.test', AF_APP_PORT='8401')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(self.fx.read_config()['ServerUrl'], 'https://gokapi.example.test/')
        self.assertEqual(self.fx.read_config()['RedirectUrl'], './login')
        self.assertEqual(marker.read_text().strip(), 'https://gokapi.example.test/')

        # 3. Temporary get_base_domain failure / empty BASE_DOMAIN -> NEVER downgrade non-loopback https://gokapi.<domain>/
        #    even when port changes!
        r_empty = self.fx.run('update', TEST_BASE_DOMAIN='', AF_APP_PORT='8402')
        self.assertEqual(r_empty.returncode, 0, r_empty.stdout + r_empty.stderr)
        self.assertEqual(self.fx.read_config()['Port'], '127.0.0.1:8402')
        self.assertEqual(self.fx.read_config()['ServerUrl'], 'https://gokapi.example.test/')
        self.assertEqual(marker.read_text().strip(), 'https://gokapi.example.test/')

        # 4. Domain changes + legacy Round-1 absolute RedirectUrl matching installer-written ServerUrl -> both reconciled
        cfg = self.fx.read_config()
        cfg['RedirectUrl'] = 'https://gokapi.example.test/login'
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
        r3 = self.fx.run('update', TEST_BASE_DOMAIN='newdomain.test', AF_APP_PORT='8401')
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertEqual(self.fx.read_config()['ServerUrl'], 'https://gokapi.newdomain.test/')
        self.assertEqual(self.fx.read_config()['RedirectUrl'], './login')
        self.assertEqual(marker.read_text().strip(), 'https://gokapi.newdomain.test/')

        # 5. Operator-customized https://gokapi.<custom>/ ServerUrl & RedirectUrl -> NOT overwritten even though prefix is https://gokapi.
        cfg = self.fx.read_config()
        cfg['ServerUrl'] = 'https://gokapi.custom.org/'
        cfg['RedirectUrl'] = 'https://gokapi.custom.org/login'
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
        r_custom_prefix = self.fx.run('update', TEST_BASE_DOMAIN='another.test', AF_APP_PORT='8405')
        self.assertEqual(r_custom_prefix.returncode, 0, r_custom_prefix.stdout + r_custom_prefix.stderr)
        self.assertEqual(self.fx.read_config()['ServerUrl'], 'https://gokapi.custom.org/')
        self.assertEqual(self.fx.read_config()['RedirectUrl'], 'https://gokapi.custom.org/login')

        # 6. Operator-customized non-gokapi ServerUrl & RedirectUrl -> preserved across updates
        cfg = self.fx.read_config()
        cfg['ServerUrl'] = 'https://files.custom.org/'
        cfg['RedirectUrl'] = 'https://custom.org/welcome'
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
        r4 = self.fx.run('update', TEST_BASE_DOMAIN='another.test', AF_APP_PORT='8405')
        self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
        self.assertEqual(self.fx.read_config()['ServerUrl'], 'https://files.custom.org/')
        self.assertEqual(self.fx.read_config()['RedirectUrl'], 'https://custom.org/welcome')

        # 7. Round 5 #6: Without a base domain, a recorded plain http://<host>:<port>/ managed URL
        #    updates on port/bind change (while operator-customized http://<host>:<other>/ is preserved).
        fx_lan = GokapiFixture()
        self.addCleanup(fx_lan.close)
        lan_marker = fx_lan.root / 'etc/gokapi/.af-managed-server-url'
        r_lan1 = fx_lan.run('install', TEST_BASE_DOMAIN='', AF_BIND_ADDRESS='192.168.1.10', AF_APP_PORT='8401')
        self.assertEqual(r_lan1.returncode, 0, r_lan1.stdout + r_lan1.stderr)
        self.assertEqual(fx_lan.read_config()['ServerUrl'], 'http://192.168.1.10:8401/')
        self.assertEqual(lan_marker.read_text().strip(), 'http://192.168.1.10:8401/')

        r_lan2 = fx_lan.run('update', TEST_BASE_DOMAIN='', AF_BIND_ADDRESS='192.168.1.10', AF_APP_PORT='8422')
        self.assertEqual(r_lan2.returncode, 0, r_lan2.stdout + r_lan2.stderr)
        self.assertEqual(fx_lan.read_config()['Port'], '192.168.1.10:8422')
        self.assertEqual(fx_lan.read_config()['ServerUrl'], 'http://192.168.1.10:8422/')
        self.assertEqual(lan_marker.read_text().strip(), 'http://192.168.1.10:8422/')

        r_lan3 = fx_lan.run('update', TEST_BASE_DOMAIN='', AF_BIND_ADDRESS='192.168.1.20', AF_APP_PORT='8433')
        self.assertEqual(r_lan3.returncode, 0, r_lan3.stdout + r_lan3.stderr)
        self.assertEqual(fx_lan.read_config()['ServerUrl'], 'http://192.168.1.20:8433/')
        self.assertEqual(lan_marker.read_text().strip(), 'http://192.168.1.20:8433/')

        # Operator-customized plain http URL that does NOT match recorded marker is preserved
        lan_cfg = fx_lan.read_config()
        lan_cfg['ServerUrl'] = 'http://192.168.1.20:9999/'
        (fx_lan.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(lan_cfg, indent=2) + '\n')
        r_lan_custom = fx_lan.run('update', TEST_BASE_DOMAIN='', AF_BIND_ADDRESS='192.168.1.20', AF_APP_PORT='8444')
        self.assertEqual(r_lan_custom.returncode, 0, r_lan_custom.stdout + r_lan_custom.stderr)
        self.assertEqual(fx_lan.read_config()['ServerUrl'], 'http://192.168.1.20:9999/')

    def test_wildcard_bind_addresses_probe_loopback_and_avoid_wildcard_server_url(self):
        cases = [
            ('0.0.0.0', '0.0.0.0:8401', 'http://127.0.0.1:8401/login', 'http://127.0.0.1:8401/'),
            ('::', '[::]:8401', 'http://[::1]:8401/login', 'http://[::1]:8401/'),
            ('[::]', '[::]:8401', 'http://[::1]:8401/login', 'http://[::1]:8401/'),
            ('::0', '[::]:8401', 'http://[::1]:8401/login', 'http://[::1]:8401/'),
            ('[::0]', '[::]:8401', 'http://[::1]:8401/login', 'http://[::1]:8401/'),
            ('0::', '[::]:8401', 'http://[::1]:8401/login', 'http://[::1]:8401/'),
            ('0:0:0:0:0:0:0:0', '[::]:8401', 'http://[::1]:8401/login', 'http://[::1]:8401/'),
            ('::ffff:0.0.0.0', '[::ffff:0.0.0.0]:8401', 'http://127.0.0.1:8401/login', 'http://127.0.0.1:8401/'),
            ('[::ffff:0.0.0.0]', '[::ffff:0.0.0.0]:8401', 'http://127.0.0.1:8401/login', 'http://127.0.0.1:8401/'),
            ('::ffff:127.0.0.1', '[::ffff:127.0.0.1]:8401', 'http://127.0.0.1:8401/login', 'http://127.0.0.1:8401/'),
            ('', '127.0.0.1:8401', 'http://127.0.0.1:8401/login', 'http://127.0.0.1:8401/'),
        ]
        for bind_val, expected_port, expected_probe, expected_server_url in cases:
            with self.subTest(bind_addr=bind_val):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                res = fx.run('install', AF_APP_PORT='8401', AF_BIND_ADDRESS=bind_val, TEST_BASE_DOMAIN='')
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                cfg = fx.read_config()
                self.assertEqual(cfg['Port'], expected_port)
                self.assertEqual(cfg['ServerUrl'], expected_server_url)
                self.assertNotIn('0.0.0.0', cfg['ServerUrl'])
                self.assertNotIn('[::]', cfg['ServerUrl'])
                self.assertNotIn('::0', cfg['ServerUrl'])
                probes = [json.loads(l) for l in (fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
                self.assertTrue(any(p['url'] == expected_probe for p in probes), probes)

    def test_confined_paths_reject_outside_datadir_dburl_and_symlinks_accept_relative_defaults(self):
        # 1. Start from healthy install
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)

        # 2. Compromised config.json pointing DataDir at /etc -> refused before mutation, /etc untouched
        cfg = self.fx.read_config()
        cfg['DataDir'] = f'{self.fx.root}/etc'
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
        cmd_count_before = len(self.fx.read_commands())
        r_etc = self.fx.run('update', TEST_VERSION='2.2.4')
        self.assertNotEqual(r_etc.returncode, 0)
        new_cmds = self.fx.read_commands()[cmd_count_before:]
        self.assertFalse(any(c['cmd'] == 'chown' and any(f'{self.fx.root}/etc' == a for a in c['args']) for c in new_cmds))
        self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'systemctl') for c in new_cmds))
        unit_text = (self.fx.root / 'etc/systemd/system/af-gokapi.service').read_text()
        self.assertNotIn(f'ReadWritePaths={self.fx.root}/var/lib/gokapi {self.fx.root}/etc', unit_text)

        # 3. Compromised config.json pointing DatabaseUrl outside /var/lib/gokapi/data -> refused before mutation
        cfg['DataDir'] = f'{self.fx.root}/var/lib/gokapi/data'
        cfg['DatabaseUrl'] = f'sqlite://{self.fx.root}/etc/evil.sqlite'
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
        cmd_count_before = len(self.fx.read_commands())
        r_db = self.fx.run('update', TEST_VERSION='2.2.4')
        self.assertNotEqual(r_db.returncode, 0)
        self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'systemctl') for c in self.fx.read_commands()[cmd_count_before:]))

        # 3b. Leading // path bypass attempts (POSIX normpath preserves exact leading //, not ///) -> refused before mutation
        exact_double_data = f'/{self.fx.root}/var/lib/gokapi/data'
        exact_double_db = f'sqlite:///{self.fx.root}/var/lib/gokapi/data/gokapi.sqlite'
        self.assertTrue(exact_double_data.startswith('//') and not exact_double_data.startswith('///'))
        self.assertTrue(
            exact_double_db[len('sqlite://'):].startswith('//')
            and not exact_double_db[len('sqlite://'):].startswith('///')
        )
        for bad_cfg in (
            {'DataDir': '//etc', 'DatabaseUrl': 'sqlite://data/gokapi.sqlite'},
            {'DataDir': exact_double_data, 'DatabaseUrl': 'sqlite://data/gokapi.sqlite'},
            {'DataDir': 'data', 'DatabaseUrl': 'sqlite:////etc/evil.sqlite'},
            {'DataDir': 'data', 'DatabaseUrl': exact_double_db},
        ):
            with self.subTest(double_slash=bad_cfg):
                cfg_ds = dict(cfg)
                cfg_ds.update(bad_cfg)
                (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg_ds, indent=2) + '\n')
                cmd_count_before = len(self.fx.read_commands())
                r_ds = self.fx.run('update', TEST_VERSION='2.2.4')
                self.assertNotEqual(r_ds.returncode, 0, f'Expected leading // refusal for {bad_cfg}')
                self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'systemctl') for c in self.fx.read_commands()[cmd_count_before:]))

        # 4. Upstream relative defaults ("data" / "sqlite://data/gokapi.sqlite") -> accepted!
        cfg['DataDir'] = 'data'
        cfg['DatabaseUrl'] = 'sqlite://data/gokapi.sqlite'
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
        r_rel = self.fx.run('update', TEST_VERSION='2.2.4')
        self.assertEqual(r_rel.returncode, 0, r_rel.stdout + r_rel.stderr)
        unit_text = (self.fx.root / 'etc/systemd/system/af-gokapi.service').read_text()
        self.assertIn(f'WorkingDirectory={self.fx.root}/var/lib/gokapi\n', unit_text)
        self.assertIn(f'ReadWritePaths={self.fx.root}/var/lib/gokapi\n', unit_text)

        # 5. Symlinked /var/lib/gokapi/data -> root-owned outside dir -> refused before mutation
        outside_dir = self.fx.root / 'etc/root-owned-target'
        outside_dir.mkdir(parents=True, exist_ok=True)
        sentinel = outside_dir / 'do-not-touch'
        sentinel.write_text('root-secret\n')
        shutil.rmtree(self.fx.root / 'var/lib/gokapi/data')
        (self.fx.root / 'var/lib/gokapi/data').symlink_to(outside_dir)
        cmd_count_before = len(self.fx.read_commands())
        r_sym = self.fx.run('update', TEST_VERSION='2.2.4')
        self.assertNotEqual(r_sym.returncode, 0)
        self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'systemctl', 'chown') for c in self.fx.read_commands()[cmd_count_before:]))
        self.assertEqual(sentinel.read_text(), 'root-secret\n')

    def test_large_release_json_over_140kb_not_exported_and_succeeds(self):
        res = self.fx.run('install', TEST_RELEASE_PAD_BYTES='160000')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((self.fx.root / 'install/.gokapi.lock').exists())
        cmds = self.fx.read_commands()
        self.assertTrue(len(cmds) > 0)
        self.assertFalse(
            any(c.get('has_release_json_env') for c in cmds),
            'RELEASE_JSON must never be exported into subprocess environments',
        )

    def test_setup_wizard_guard_env_enforcement_and_readiness_rollback(self):
        # 1. Pre-existing hijacked gokapi.env is forced back to canonical config/data dirs,
        #    GOKAPI_CONFIG_FILE is stripped, and TRUSTED_PROXIES upgraded to include ::1
        env_file = self.fx.root / 'etc/gokapi/gokapi.env'
        env_file.parent.mkdir(parents=True, exist_ok=True)
        env_file.write_text(
            'GOKAPI_CONFIG_DIR=/tmp/hijack-config\n'
            'GOKAPI_DATA_DIR=/tmp/hijack-data\n'
            'GOKAPI_CONFIG_FILE=/tmp/missing.json\n'
            'GOKAPI_PORT=9999\n'
            'GOKAPI_TRUSTED_PROXIES=127.0.0.1\n'
            'GOKAPI_USE_CLOUDFLARE=true\n'
        )
        r_ok = self.fx.run('install', AF_APP_PORT='8401')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        env_text = env_file.read_text()
        self.assertIn(f'GOKAPI_CONFIG_DIR={self.fx.root}/var/lib/gokapi/config\n', env_text)
        self.assertIn(f'GOKAPI_DATA_DIR={self.fx.root}/var/lib/gokapi/data\n', env_text)
        self.assertIn('GOKAPI_PORT=8401\n', env_text)
        self.assertIn('GOKAPI_TRUSTED_PROXIES=127.0.0.1,::1\n', env_text)
        self.assertIn('GOKAPI_USE_CLOUDFLARE=true\n', env_text)
        self.assertNotIn('GOKAPI_CONFIG_FILE', env_text)
        self.assertNotIn('/tmp/hijack', env_text)

        # 2. Readiness fails and rolls back when /login returns maintenance mode or /setup/start returns 200
        for mode in ('maintenance', 'setup_open', 'full_setup'):
            with self.subTest(setup_mode=mode):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                r_fail = fx.run('install', TEST_SETUP_MODE=mode)
                self.assertNotEqual(r_fail.returncode, 0, f'Expected failure for setup mode {mode}')
                self.assertFalse((fx.root / 'install/.gokapi.lock').exists())
                self.assertFalse((fx.root / 'etc/systemd/system/af-gokapi.service').exists())
                self.assertFalse((fx.root / 'systemd-state/af-gokapi.enabled').exists())
                self.assertFalse((fx.root / 'opt/gokapi').exists())

    def test_update_preserves_operator_config_env_uploads_db_and_secrets(self):
        res1 = self.fx.run('install', TEST_VERSION='2.2.3', AF_APP_PORT='8401')
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')
        self.assertIn('gokapi-linux_amd64.zip', (self.fx.root / 'commands.jsonl').read_text())

        orig_cfg = self.fx.read_config()
        orig_salt_admin = orig_cfg['Authentication']['SaltAdmin']
        orig_salt_files = orig_cfg['Authentication']['SaltFiles']
        orig_users = self.fx.read_users()

        # Simulate operator edits to config.json, gokapi.env, uploaded file, and SQLite rows
        orig_cfg['PublicName'] = 'My Custom Share'
        orig_cfg['SaveIp'] = True
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(orig_cfg, indent=2) + '\n')
        env_file = self.fx.root / 'etc/gokapi/gokapi.env'
        env_file.write_text(env_file.read_text() + 'GOKAPI_USE_CLOUDFLARE=true\nGOKAPI_MAX_FILESIZE=2048\n')
        upload_file = self.fx.root / 'var/lib/gokapi/data/uploaded-blob-01'
        upload_file.write_bytes(b'precious-upload-data')
        conn = sqlite3.connect(self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite')
        conn.execute(
            "INSERT INTO Users (Name, Password, Permissions, Userlevel, LastOnline, ResetPassword) "
            "VALUES ('alice', 'alicehash', 0, 2, 0, 0)"
        )
        conn.commit()
        conn.close()

        res2 = self.fx.run(
            'update',
            TEST_VERSION='2.2.4',
            AF_APP_PORT='8415',
            MASTER_PASS='different-master-pass',
            AF_CONFIG_PASS='ignored-because-keep-secrets',
            AF_KEEP_EXISTING_SECRETS='1',
        )
        self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')
        self.assertIn('gokapi-2.2.4_linux-amd64.zip', (self.fx.root / 'commands.jsonl').read_text())

        updated_cfg = self.fx.read_config()
        self.assertEqual(updated_cfg['Port'], '127.0.0.1:8415')
        self.assertEqual(updated_cfg['PublicName'], 'My Custom Share')
        self.assertTrue(updated_cfg['SaveIp'])
        self.assertEqual(updated_cfg['Authentication']['SaltAdmin'], orig_salt_admin)
        self.assertEqual(updated_cfg['Authentication']['SaltFiles'], orig_salt_files)

        env_text = env_file.read_text()
        self.assertIn('GOKAPI_PORT=8415', env_text)
        self.assertNotIn('GOKAPI_PORT=8401', env_text)
        self.assertIn('GOKAPI_USE_CLOUDFLARE=true', env_text)
        self.assertIn('GOKAPI_MAX_FILESIZE=2048', env_text)

        self.assertEqual(upload_file.read_bytes(), b'precious-upload-data')
        users_after = self.fx.read_users()
        self.assertEqual(users_after[0], orig_users[0])
        self.assertEqual(len(users_after), 2)
        self.assertEqual(users_after[1][1], 'alice')

        # Directory modes (0750) and file modes (0600) preserved/enforced after update
        for d_rel in ('var/lib/gokapi', 'var/lib/gokapi/config', 'var/lib/gokapi/data', 'etc/gokapi'):
            self.assertEqual((self.fx.root / d_rel).stat().st_mode & 0o777, 0o750, d_rel)
        for f_rel in (
            'var/lib/gokapi/config/config.json',
            'var/lib/gokapi/data/gokapi.sqlite',
            'etc/gokapi/gokapi.env',
            'etc/gokapi/.af-managed-server-url',
        ):
            self.assertEqual((self.fx.root / f_rel).stat().st_mode & 0o777, 0o600, f_rel)

    def test_reinstall_secret_rotation_policy_and_force_rotation_without_rename(self):
        self.assertEqual(self.fx.run('install').returncode, 0)
        cfg_before = self.fx.read_config()
        orig_salt = cfg_before['Authentication']['SaltAdmin']
        orig_hash = self.fx.read_users()[0][2]

        # Seed an active session and a secondary user to verify rotation clears sessions without breaking SaltAdmin
        conn = sqlite3.connect(self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite')
        conn.execute("INSERT INTO Sessions (Id, RenewAt, ValidUntil, UserId) VALUES ('sess1', 100, 200, 1)")
        conn.execute(
            "INSERT INTO Users (Name, Password, Permissions, Userlevel, LastOnline, ResetPassword) "
            "VALUES ('bob', 'bobhash', 0, 2, 0, 0)"
        )
        conn.commit()
        conn.close()

        # AF_KEEP_EXISTING_SECRETS=true with AF_CONFIG_PASS -> must NOT rotate
        r1 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='true', AF_CONFIG_PASS='should-not-apply')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual(self.fx.read_users()[0][2], orig_hash)

        # AF_KEEP_EXISTING_SECRETS=0 with EMPTY AF_CONFIG_PASS -> must NOT rotate
        r2 = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='', MASTER_PASS='other-master-123')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(self.fx.read_users()[0][2], orig_hash)

        # AF_KEEP_EXISTING_SECRETS=0 with nonempty AF_CONFIG_PASS and different MASTER_USER ->
        # MUST rotate password, keep SaltAdmin, clear Sessions, and NOT rename SuperAdmin!
        r3 = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotated-secret-456',
            MASTER_USER='DifferentMasterUser',
        )
        self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
        self.assertEqual(self.fx.read_config()['Authentication']['SaltAdmin'], orig_salt)
        self.assertEqual(self.fx.read_config()['Authentication']['Username'], 'adminuser')
        expected_rotated = hashlib.sha1(('rotated-secret-456' + orig_salt).encode('utf-8')).hexdigest()
        users = self.fx.read_users()
        self.assertEqual(users[0][1], 'adminuser')
        self.assertEqual(users[0][2], expected_rotated)
        self.assertEqual(users[1][1:3], ('bob', 'bobhash'))
        conn = sqlite3.connect(self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite')
        self.assertEqual(conn.execute('SELECT COUNT(*) FROM Sessions').fetchone()[0], 0)
        conn.execute("INSERT INTO Sessions (Id, RenewAt, ValidUntil, UserId) VALUES ('sess2', 100, 200, 1)")
        conn.commit()
        conn.close()
        self.assertNotIn('rotated-secret-456', r3.stdout + r3.stderr)
        self.assertNotIn('rotated-secret-456', (self.fx.root / 'commands.jsonl').read_text())

        # AF_FORCE_PASSWORD_ROTATION=1 with empty AF_CONFIG_PASS -> rotates to MASTER_PASS without renaming
        r4 = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_FORCE_PASSWORD_ROTATION='1',
            AF_CONFIG_PASS='',
            MASTER_USER='AnotherMaster',
            MASTER_PASS='forced-rotated-pass-789',
        )
        self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
        expected_forced = hashlib.sha1(('forced-rotated-pass-789' + orig_salt).encode('utf-8')).hexdigest()
        users = self.fx.read_users()
        self.assertEqual(users[0][1], 'adminuser')
        self.assertEqual(users[0][2], expected_forced)
        self.assertEqual(self.fx.read_config()['Authentication']['Username'], 'adminuser')
        conn = sqlite3.connect(self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite')
        self.assertEqual(conn.execute('SELECT COUNT(*) FROM Sessions').fetchone()[0], 0)
        conn.close()

        # Explicit AF_CONFIG_USER during rotation -> renames SuperAdmin intentionally
        r5 = self.fx.run(
            'reinstall',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_USER='ExplicitAdmin',
            AF_CONFIG_PASS='explicit-rename-pass-999',
        )
        self.assertEqual(r5.returncode, 0, r5.stdout + r5.stderr)
        self.assertEqual(self.fx.read_users()[0][1], 'explicitadmin')
        self.assertEqual(self.fx.read_config()['Authentication']['Username'], 'explicitadmin')

    def test_pre_mutation_credential_and_version_validation(self):
        # Short password (< 8 chars) refused before any apt-get / curl / useradd / systemctl
        r_short = self.fx.run('install', MASTER_PASS='short77')
        self.assertNotEqual(r_short.returncode, 0)
        self.assertEqual(self.fx.read_commands(), [])
        self.assertFalse((self.fx.root / 'opt/gokapi').exists())

        # Bad username refused before any mutation
        for bad_user in ('', '-bad', 'bad user', 'bad/user'):
            r_u = self.fx.run('install', MASTER_USER=bad_user)
            self.assertNotEqual(r_u.returncode, 0, f'Expected failure for username {bad_user}')
            self.assertEqual(self.fx.read_commands(), [])

        # Untested / incompatible versions on fresh install (2.1.0, 2.2.0, 2.2.2, 2.3.0, 3.0.0)
        # refused BEFORE apt-get or any filesystem mutation.
        for bad_ver in ('2.1.0', '2.2.0', '2.2.2', '2.3.0', '3.0.0'):
            with self.subTest(bad_ver=bad_ver):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                fx.build_release(bad_ver, goarch='amd64')
                r_ver = fx.run('install', TEST_VERSION=bad_ver)
                self.assertNotEqual(r_ver.returncode, 0, f'Expected fresh-install refusal for {bad_ver}')
                self.assertFalse(
                    any(c['cmd'] in ('apt-get', 'useradd', 'systemctl', 'chown') for c in fx.read_commands()),
                    f'Version {bad_ver} must be refused before apt-get/mutation: {fx.read_commands()}',
                )
                self.assertFalse((fx.root / 'opt/gokapi').exists())
                self.assertFalse((fx.root / 'var/lib/gokapi/config/config.json').exists())

        # Explicit AF_TARGET_VERSION=2.2.2 or invalid underscore dpkg suffix refused before curl or apt-get
        for bad_pin in ('2.2.2', '2.2.4_bad'):
            with self.subTest(bad_pin=bad_pin):
                fx_pin = GokapiFixture()
                self.addCleanup(fx_pin.close)
                r_pin = fx_pin.run('install', AF_TARGET_VERSION=bad_pin)
                self.assertNotEqual(r_pin.returncode, 0, f'Expected refusal for AF_TARGET_VERSION={bad_pin}')
                self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'useradd', 'systemctl') for c in fx_pin.read_commands()))

        # Updating an ALREADY-installed 2.2.4 to 2.3.0 (existing state, no fresh seed) succeeds
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        self.fx.build_release('2.3.0', goarch='amd64')
        r_upg = self.fx.run('update', TEST_VERSION='2.3.0')
        self.assertEqual(r_upg.returncode, 0, r_upg.stdout + r_upg.stderr)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.3.0')

        # Short rotation password on existing install fails before stopping service or mutating
        cmd_before = len(self.fx.read_commands())
        r_rot_short = self.fx.run('reinstall', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='1234567')
        self.assertNotEqual(r_rot_short.returncode, 0)
        self.assertEqual(len(self.fx.read_commands()), cmd_before)
        self.assertTrue((self.fx.root / 'systemd-state/af-gokapi.active').exists())

    def test_checksum_mismatch_and_missing_digest_fail_before_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
        old_bin = (self.fx.root / 'opt/gokapi/gokapi').read_text()

        # Bad GitHub asset digest -> fail closed, no mutation, service remains active
        r_bad = self.fx.run('update', TEST_VERSION='2.2.4', TEST_DIGEST_MODE='bad_release_json')
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')
        self.assertEqual((self.fx.root / 'opt/gokapi/gokapi').read_text(), old_bin)
        self.assertTrue((self.fx.root / 'systemd-state/af-gokapi.active').exists())

        # Missing digest -> fail closed
        r_missing = self.fx.run('update', TEST_VERSION='2.2.4', TEST_DIGEST_MODE='missing_digest')
        self.assertNotEqual(r_missing.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')

        # Bad .sha256 sidecar -> fail closed
        r_bad_sidecar = self.fx.run('update', TEST_VERSION='2.2.4', TEST_DIGEST_MODE='bad_sidecar_sha256')
        self.assertNotEqual(r_bad_sidecar.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')

        # Valid GitHub release digest -> succeeds
        r_ok = self.fx.run('update', TEST_VERSION='2.2.4', TEST_DIGEST_MODE='release_json')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')

    def test_downgrade_refused_unless_explicitly_allowed(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        r_deny = self.fx.run('update', TEST_VERSION='2.2.3', AF_TARGET_VERSION='2.2.3')
        self.assertNotEqual(r_deny.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')

        r_allow = self.fx.run('update', TEST_VERSION='2.2.3', AF_TARGET_VERSION='2.2.3', AF_ALLOW_DOWNGRADE='1')
        self.assertEqual(r_allow.returncode, 0, r_allow.stdout + r_allow.stderr)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')

    def test_failed_activation_rolls_back_binary_config_env_unit_and_sqlite_wal_shm(self):
        # Fresh install failure leaves no lock, no binary, no config, no sqlite, no env, and unit disabled + removed
        r_fresh_fail = self.fx.run('install', TEST_FAILURE='readiness')
        self.assertNotEqual(r_fresh_fail.returncode, 0)
        self.assertFalse((self.fx.root / 'install/.gokapi.lock').exists())
        self.assertFalse((self.fx.root / 'opt/gokapi').exists())
        self.assertFalse((self.fx.root / 'var/lib/gokapi/config/config.json').exists())
        self.assertFalse((self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite').exists())
        self.assertFalse((self.fx.root / 'etc/gokapi/gokapi.env').exists())
        self.assertFalse((self.fx.root / 'etc/gokapi/.af-managed-server-url').exists())
        self.assertFalse((self.fx.root / 'etc/systemd/system/af-gokapi.service').exists())
        self.assertFalse((self.fx.root / 'systemd-state/af-gokapi.enabled').exists())
        self.assertFalse((self.fx.root / 'systemd-state/af-gokapi.active').exists())

        # Healthy 2.2.3 install
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.3', AF_APP_PORT='8401').returncode, 0)
        old_bin = (self.fx.root / 'opt/gokapi/gokapi').read_text()
        old_cfg = (self.fx.root / 'var/lib/gokapi/config/config.json').read_text()
        old_env = (self.fx.root / 'etc/gokapi/gokapi.env').read_text()
        old_marker = (self.fx.root / 'etc/gokapi/.af-managed-server-url').read_text()
        old_users = self.fx.read_users()
        db_wal = self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite-wal'
        db_shm = self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite-shm'
        db_journal = self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite-journal'
        db_wal.write_bytes(b'sqlite-wal-before')
        db_shm.write_bytes(b'sqlite-shm-before')
        db_journal.write_bytes(b'sqlite-journal-before')

        # Attempt update to 2.2.4 with port change + domain change + password rotation that fails readiness
        r_fail = self.fx.run(
            'update',
            TEST_VERSION='2.2.4',
            TEST_BASE_DOMAIN='broken-update.test',
            AF_APP_PORT='8499',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotated-during-failed-update',
            TEST_FAILURE='readiness',
        )
        self.assertNotEqual(r_fail.returncode, 0)

        # Verify full rollback of binary, receipt, config.json, gokapi.env, marker, sqlite + WAL/SHM/journal, and active service
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')
        self.assertEqual((self.fx.root / 'opt/gokapi/gokapi').read_text(), old_bin)
        self.assertEqual((self.fx.root / 'var/lib/gokapi/config/config.json').read_text(), old_cfg)
        self.assertEqual((self.fx.root / 'etc/gokapi/gokapi.env').read_text(), old_env)
        self.assertEqual((self.fx.root / 'etc/gokapi/.af-managed-server-url').read_text(), old_marker)
        self.assertEqual(db_wal.read_bytes(), b'sqlite-wal-before')
        self.assertEqual(db_shm.read_bytes(), b'sqlite-shm-before')
        self.assertEqual(db_journal.read_bytes(), b'sqlite-journal-before')
        self.assertEqual(self.fx.read_users(), old_users)
        self.assertTrue((self.fx.root / 'systemd-state/af-gokapi.active').exists())

    def test_retained_uninstall_reinstall_and_delete_data_purge(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
        self.assertEqual(self.fx.run('update', TEST_VERSION='2.2.4').returncode, 0)
        orig_users = self.fx.read_users()
        (self.fx.root / 'var/lib/gokapi/operator-data.sentinel').write_text('keep-me\n')

        # Retained uninstall (DELETE_DATA=false)
        r_ret = self.fx.run('remove', DELETE_DATA='false')
        self.assertEqual(r_ret.returncode, 0, r_ret.stdout + r_ret.stderr)
        self.assertFalse((self.fx.root / 'etc/systemd/system/af-gokapi.service').exists())
        self.assertFalse((self.fx.root / 'opt/gokapi').exists())
        self.assertFalse((self.fx.root / 'install/.gokapi.lock').exists())
        self.assertTrue((self.fx.root / 'install/.gokapi.retained').exists())
        self.assertTrue((self.fx.root / 'var/lib/gokapi/operator-data.sentinel').exists())
        self.assertTrue((self.fx.root / 'var/lib/gokapi/config/config.json').exists())
        self.assertTrue((self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite').exists())
        self.assertTrue((self.fx.root / 'etc/gokapi/gokapi.env').exists())
        self.assertTrue((self.fx.root / 'users/gokapi').exists())

        # Reinstall after retained uninstall preserves data + secrets
        r_re = self.fx.run('install', TEST_VERSION='2.2.4')
        self.assertEqual(r_re.returncode, 0, r_re.stdout + r_re.stderr)
        self.assertTrue((self.fx.root / 'var/lib/gokapi/operator-data.sentinel').exists())
        self.assertEqual(self.fx.read_users(), orig_users)

        # Full purge (DELETE_DATA=true)
        r_purge = self.fx.run('remove', DELETE_DATA='true')
        self.assertEqual(r_purge.returncode, 0, r_purge.stdout + r_purge.stderr)
        self.assertFalse((self.fx.root / 'opt/gokapi').exists())
        self.assertFalse(list((self.fx.root / 'opt').glob('gokapi.af-backup.*')))
        self.assertFalse((self.fx.root / 'var/lib/gokapi').exists())
        self.assertFalse((self.fx.root / 'etc/gokapi').exists())
        self.assertFalse((self.fx.root / 'users/gokapi').exists())
        self.assertFalse((self.fx.root / 'install/.gokapi.lock').exists())
        self.assertFalse((self.fx.root / 'install/.gokapi.retained').exists())

    def test_port_validation_and_ipv6_bind_override(self):
        for bad_port in ('80', '1023', '65536', 'notaport'):
            r = self.fx.run('install', AF_APP_PORT=bad_port)
            self.assertNotEqual(r.returncode, 0, f'Expected failure for port {bad_port}')

        r_v6 = self.fx.run('install', AF_APP_PORT='8401', AF_BIND_ADDRESS='::1')
        self.assertEqual(r_v6.returncode, 0, r_v6.stdout + r_v6.stderr)
        self.assertEqual(self.fx.read_config()['Port'], '[::1]:8401')
        probes = [json.loads(l) for l in (self.fx.root / 'readiness-probes.jsonl').read_text().splitlines()]
        self.assertTrue(any(p['url'] == 'http://[::1]:8401/login' for p in probes))
        self.assertTrue(any(p['url'] == 'http://[::1]:8401/setup/start' for p in probes))

    def test_arm64_armhf_and_zip_traversal_rejected(self):
        self.fx.build_release('2.2.4', goarch='arm64')
        res = self.fx.run('install', TEST_ARCH='arm64')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')
        self.assertIn('gokapi-2.2.4_linux-arm64.zip', (self.fx.root / 'commands.jsonl').read_text())

        self.fx.build_release('2.2.4', goarch='arm')
        res_arm = self.fx.run('reinstall', TEST_ARCH='armhf')
        self.assertEqual(res_arm.returncode, 0, res_arm.stdout + res_arm.stderr)
        self.assertIn('gokapi-2.2.4_linux-arm.zip', (self.fx.root / 'commands.jsonl').read_text())

        # Malicious ZIP with path traversal must fail extraction before mutation
        self.fx.build_release('2.2.5', goarch='amd64', extra_entries={'../evil': b'pwn'})
        r_evil = self.fx.run('update', TEST_VERSION='2.2.5', TEST_ARCH='amd64')
        self.assertNotEqual(r_evil.returncode, 0)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')

    def test_external_redis_database_preserved_without_sqlite_mutation(self):
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
        cfg = self.fx.read_config()
        cfg['DatabaseUrl'] = 'redis://127.0.0.1:6379/?prefix=gokapi'
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
        (self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite').unlink()

        res = self.fx.run('update', TEST_VERSION='2.2.4', AF_APP_PORT='8420')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        cfg_after = self.fx.read_config()
        self.assertEqual(cfg_after['DatabaseUrl'], 'redis://127.0.0.1:6379/?prefix=gokapi')
        self.assertEqual(cfg_after['Port'], '127.0.0.1:8420')
        self.assertFalse((self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite').exists())

    def test_schema_drift_guard_matches_upstream_v2_2_4(self):
        installer_src = (ROOT / 'packages/package/install/installpackage-gokapi').read_text()
        m = re.search(r'SCHEMA_SQL = """(.*?)"""', installer_src, re.DOTALL)
        self.assertIsNotNone(m, 'SCHEMA_SQL constant not found in installpackage-gokapi')
        self.assertEqual(m.group(1), EXPECTED_V14_SCHEMA_SQL)
        self.assertIn('PRAGMA user_version = 14;', installer_src)
        self.assertIn('"ConfigVersion": 22,', installer_src)

    def test_pre_stop_and_stop_time_symlink_leaves_target_mode_untouched(self):
        # Round 3 #1: a symlinked data/ or config/ dir at pre-stop or during systemctl stop must
        # fail closed and NEVER chmod the symlink target.
        for hook_env, hook_name in (
            ('TEST_PRE_STOP_RACE_HOOK', 'symlink_data'),
            ('TEST_PRE_STOP_RACE_HOOK', 'symlink_config'),
            ('TEST_STOP_RACE_HOOK', 'symlink_data'),
            ('TEST_STOP_RACE_HOOK', 'symlink_config'),
        ):
            with self.subTest(phase=hook_env, hook=hook_name):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                self.assertEqual(fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
                outside = fx.root / 'etc/outside-mode-sentinel'
                outside.mkdir(parents=True, exist_ok=True)
                outside.chmod(0o711)

                r_fail = fx.run(
                    'update',
                    TEST_VERSION='2.2.4',
                    **{hook_env: hook_name, 'TEST_RACE_TARGET': str(outside)},
                )
                self.assertNotEqual(r_fail.returncode, 0, f'Expected failure for {hook_env}={hook_name}')
                self.assertEqual(
                    outside.stat().st_mode & 0o777,
                    0o711,
                    f'Symlink target mode was mutated during {hook_env}={hook_name}',
                )

    def test_post_stop_confinement_and_hardlink_revalidation_fail_closed_and_rollback(self):
        # Round 3 #2a: config.json rewritten to unconfined DataDir or DatabaseUrl right before stop -> fail closed & rollback
        for race_hook in ('unconfined_datadir', 'unconfined_dburl'):
            with self.subTest(config_race=race_hook):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                self.assertEqual(fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
                old_bin = (fx.root / 'opt/gokapi/gokapi').read_text()

                r_fail = fx.run('update', TEST_VERSION='2.2.4', TEST_STOP_RACE_HOOK=race_hook)
                self.assertNotEqual(r_fail.returncode, 0)
                self.assertEqual((fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')
                self.assertEqual((fx.root / 'opt/gokapi/gokapi').read_text(), old_bin)

        # Round 3 #2b + Round 4 #8: hard-linked gokapi.sqlite / -wal / -shm / -journal introduced before stop ->
        # fail closed, rollback, and never chmod the hard-linked outside target file.
        for hl_hook in ('hardlink_sqlite', 'hardlink_wal', 'hardlink_shm', 'hardlink_journal'):
            with self.subTest(hardlink_race=hl_hook):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                self.assertEqual(fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
                old_bin = (fx.root / 'opt/gokapi/gokapi').read_text()
                outside_file = fx.root / 'etc/outside-hardlink-target'
                outside_file.write_text('sensitive-root-file\n')
                outside_file.chmod(0o644)

                r_fail = fx.run(
                    'update',
                    TEST_VERSION='2.2.4',
                    TEST_STOP_RACE_HOOK=hl_hook,
                    TEST_RACE_TARGET=str(outside_file),
                )
                self.assertNotEqual(r_fail.returncode, 0, f'Expected hard-link refusal for {hl_hook}')
                self.assertEqual(
                    outside_file.stat().st_mode & 0o777,
                    0o644,
                    f'Hard-link target mode was mutated for {hl_hook}',
                )
                self.assertEqual((fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')
                self.assertEqual((fx.root / 'opt/gokapi/gokapi').read_text(), old_bin)

    def test_empty_and_whitespace_config_json_handling(self):
        # Round 3 #4a: empty or whitespace-only config.json WITHOUT existing DB is treated consistently as fresh
        # (credential validation + version gate apply, and valid fresh install succeeds).
        for payload in ('', '   \n\t \n'):
            with self.subTest(mode='no_db', payload=repr(payload)):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                cfg_file = fx.root / 'var/lib/gokapi/config/config.json'
                cfg_file.parent.mkdir(parents=True, exist_ok=True)
                cfg_file.write_text(payload)

                r_short = fx.run('install', MASTER_PASS='short77')
                self.assertNotEqual(r_short.returncode, 0)
                self.assertEqual(fx.read_commands(), [])

                fx.build_release('2.2.2', goarch='amd64')
                r_old = fx.run('install', TEST_VERSION='2.2.2')
                self.assertNotEqual(r_old.returncode, 0)
                self.assertFalse(any(c['cmd'] == 'apt-get' for c in fx.read_commands()))

                r_ok = fx.run('install', TEST_VERSION='2.2.4')
                self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
                self.assertEqual(fx.read_config()['ConfigVersion'], 22)
                self.assertEqual(len(fx.read_users()), 1)

        # Round 3 #4b: empty or whitespace-only config.json ALONGSIDE an existing SQLite DB is refused
        # before any mutation (regenerating salts would invalidate existing users' passwords).
        for payload in ('', '   \n\t \n'):
            with self.subTest(mode='with_existing_db', payload=repr(payload)):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                self.assertEqual(fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
                orig_users = fx.read_users()
                (fx.root / 'var/lib/gokapi/config/config.json').write_text(payload)
                cmd_before = len(fx.read_commands())

                r_refuse = fx.run('update', TEST_VERSION='2.2.4')
                self.assertNotEqual(r_refuse.returncode, 0)
                self.assertIn('salt', (r_refuse.stdout + r_refuse.stderr).lower())
                self.assertEqual(len(fx.read_commands()), cmd_before)
                self.assertEqual(fx.read_users(), orig_users)

        # A MISSING config.json next to an existing database is refused before apt-get/stop too.
        fx = GokapiFixture()
        self.addCleanup(fx.close)
        self.assertEqual(fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        orig_users = fx.read_users()
        (fx.root / 'var/lib/gokapi/config/config.json').unlink()
        cmd_before = len(fx.read_commands())
        r_missing = fx.run('update', TEST_VERSION='2.2.4')
        self.assertNotEqual(r_missing.returncode, 0)
        self.assertIn('missing', (r_missing.stdout + r_missing.stderr).lower())
        self.assertEqual(len(fx.read_commands()), cmd_before)
        self.assertEqual(fx.read_users(), orig_users)

    def test_failed_setup_mode_check_does_not_prune_older_backups(self):
        # Round 3 #5: finish_app_archive_update must run AFTER /login + /setup/start checks so
        # older backups are never pruned when setup-mode readiness fails.
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
        older_backups = []
        for idx in range(1, 4):
            bdir = self.fx.root / f'opt/gokapi.af-backup.old00{idx}'
            bdir.mkdir(parents=True, exist_ok=True)
            (bdir / '.af-archive-owner').write_text('af-gokapi\n')
            older_backups.append(bdir)

        r_fail = self.fx.run('update', TEST_VERSION='2.2.4', TEST_SETUP_MODE='setup_open')
        self.assertNotEqual(r_fail.returncode, 0)
        for bdir in older_backups:
            self.assertTrue(bdir.is_dir(), f'Older backup {bdir.name} was prematurely pruned on failed setup check')

        # Once the update actually succeeds, pruning runs and reduces completed backups to 2
        r_ok = self.fx.run('update', TEST_VERSION='2.2.4', TEST_SETUP_MODE='')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        remaining = [p for p in (self.fx.root / 'opt').glob('gokapi.af-backup.*') if p.is_dir()]
        self.assertLessEqual(len(remaining), 2)

    def test_env_reconciler_last_wins_quotes_and_private_scratch_when_unset(self):
        # Round 3 #7a: systemd EnvironmentFile is last-wins + strip quotes before matching legacy 127.0.0.1
        env_file = self.fx.root / 'etc/gokapi/gokapi.env'
        env_file.parent.mkdir(parents=True, exist_ok=True)
        env_file.write_text(
            'GOKAPI_TRUSTED_PROXIES=127.0.0.1\n'
            'GOKAPI_TRUSTED_PROXIES=10.0.0.1,127.0.0.1\n'
        )
        r1 = self.fx.run('install', AF_APP_PORT='8401')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        tp_lines = [l for l in env_file.read_text().splitlines() if l.startswith('GOKAPI_TRUSTED_PROXIES=')]
        self.assertEqual(tp_lines, ['GOKAPI_TRUSTED_PROXIES=10.0.0.1,127.0.0.1'])

        # Quoted legacy "127.0.0.1" as the LAST line -> stripped and upgraded to 127.0.0.1,::1
        for quoted in ('"127.0.0.1"', "'127.0.0.1'"):
            with self.subTest(quoted=quoted):
                env_file.write_text(
                    'GOKAPI_TRUSTED_PROXIES=10.0.0.1\n'
                    f'GOKAPI_TRUSTED_PROXIES={quoted}\n'
                )
                r_q = self.fx.run('update', AF_APP_PORT='8401')
                self.assertEqual(r_q.returncode, 0, r_q.stdout + r_q.stderr)
                tp_lines = [l for l in env_file.read_text().splitlines() if l.startswith('GOKAPI_TRUSTED_PROXIES=')]
                self.assertEqual(tp_lines, ['GOKAPI_TRUSTED_PROXIES=127.0.0.1,::1'])

        # Round 3 #7c: when AF_JOB_SCRATCH_ROOT is unset, download into a private mktemp -d (not bare /var/tmp)
        fx_scratch = GokapiFixture()
        self.addCleanup(fx_scratch.close)
        r_unset = fx_scratch.run('install', AF_JOB_SCRATCH_ROOT='')
        self.assertEqual(r_unset.returncode, 0, r_unset.stdout + r_unset.stderr)
        download_targets = []
        for cmd in fx_scratch.read_commands():
            if cmd['cmd'] == 'curl' and '-o' in cmd['args']:
                target = cmd['args'][cmd['args'].index('-o') + 1]
                if target.endswith('.zip'):
                    download_targets.append(target)
        self.assertTrue(download_targets, 'Expected a .zip download target')
        var_tmp = str(fx_scratch.root / 'var/tmp')
        for target in download_targets:
            parent = os.path.dirname(target)
            self.assertNotEqual(parent, var_tmp, f'Downloaded into bare /var/tmp instead of private mktemp -d: {target}')
            self.assertTrue(
                os.path.basename(parent).startswith('gokapi-work-'),
                f'Expected private gokapi-work-* scratch dir, got: {target}',
            )
        # Private scratch dir must be cleaned up after completion
        leftovers = list((fx_scratch.root / 'var/tmp').glob('gokapi-work-*'))
        self.assertEqual(leftovers, [], f'Private scratch dir leaked: {leftovers}')

    def test_fresh_install_falls_back_to_newest_compatible_2_2_release_when_latest_exceeds_range(self):
        # Round 4 #1 + Round 5 #7: latest=2.3.0 with 2.2.4 available in releases list API -> installs 2.2.4 with warning
        # (skipping drafts, prereleases, non-draft 2.2.5 missing linux-amd64 asset, non-draft 2.2.6 missing sha256 digest,
        # and trailing-newline tag names; verifying digest from that release's asset JSON, never exporting RELEASE_JSON).
        releases_file = self.fx.root / 'releases-list.json'
        self.fx.build_release('2.3.0', goarch='amd64')
        self.fx.build_release('2.2.5', goarch='amd64')
        self.fx.build_release('2.2.5', goarch='arm64')
        self.fx.build_release('2.2.6', goarch='amd64')
        self.fx.build_release('2.2.7', goarch='amd64')
        rel_227_newline = self.fx.make_release_entry('2.2.7')
        rel_227_newline['tag_name'] = 'v2.2.7\n'
        releases = [
            self.fx.make_release_entry('2.3.0'),
            rel_227_newline,
            self.fx.make_release_entry('2.2.6', digest_override=''),
            self.fx.make_release_entry('2.2.5', goarch='arm64'),
            self.fx.make_release_entry('2.2.5', include_asset=False),
            self.fx.make_release_entry('2.2.5', draft=True),
            self.fx.make_release_entry('2.2.5', prerelease=True),
            self.fx.make_release_entry('2.2.4'),
            self.fx.make_release_entry('2.2.3'),
        ]
        releases_file.write_text(json.dumps(releases))

        r_ok = self.fx.run(
            'install',
            TEST_VERSION='2.3.0',
            TEST_RELEASES_LIST_FILE=str(releases_file),
        )
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')
        self.assertIn('[WARN]', r_ok.stderr)
        self.assertIn('2.3.0', r_ok.stderr)
        self.assertIn('2.2.4', r_ok.stderr)
        self.assertFalse(any(c.get('has_release_json_env') for c in self.fx.read_commands()))

        # Round 5 #7: GitHub API fetch errors (403 rate limit / API error object) surface the fetch error
        # instead of misleadingly reporting "no compatible 2.2.x >= 2.2.3 release found".
        for err_mode, expected_substr in (('403', '403'), ('json_error', 'rate limit')):
            with self.subTest(github_api_error=err_mode):
                fx_err = GokapiFixture()
                self.addCleanup(fx_err.close)
                fx_err.build_release('2.3.0', goarch='amd64')
                r_err = fx_err.run(
                    'install',
                    TEST_VERSION='2.3.0',
                    TEST_RELEASES_LIST_ERROR=err_mode,
                )
                self.assertNotEqual(r_err.returncode, 0)
                combined_err = (r_err.stdout + r_err.stderr).lower()
                self.assertIn(expected_substr, combined_err)
                self.assertNotIn('no compatible 2.2.x', combined_err)
                self.assertFalse((fx_err.root / 'opt/gokapi').exists())

        # Pagination: page 1 has 100 2.3.x releases, page 2 has 2.2.4 -> paginates and installs 2.2.4
        fx_page = GokapiFixture()
        self.addCleanup(fx_page.close)
        fx_page.build_release('2.3.99', goarch='amd64')
        paged_releases = [
            {'tag_name': f'v2.3.{99 - i}', 'draft': False, 'prerelease': False, 'assets': []}
            for i in range(100)
        ]
        paged_releases.append(fx_page.make_release_entry('2.2.4'))
        paged_file = fx_page.root / 'paged-releases.json'
        paged_file.write_text(json.dumps(paged_releases))
        r_page = fx_page.run(
            'install',
            TEST_VERSION='2.3.99',
            TEST_RELEASES_LIST_FILE=str(paged_file),
        )
        self.assertEqual(r_page.returncode, 0, r_page.stdout + r_page.stderr)
        self.assertEqual((fx_page.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')
        self.assertIn('2.3.99', r_page.stderr)
        curl_urls = [
            next((a for a in c['args'] if a.startswith('http')), '')
            for c in fx_page.read_commands()
            if c['cmd'] == 'curl'
        ]
        self.assertTrue(any('page=2' in u for u in curl_urls), curl_urls)

        # Bad digest in selected release from list API -> fails closed (digest taken from release JSON, never synthesized)
        fx_bad_digest = GokapiFixture()
        self.addCleanup(fx_bad_digest.close)
        bad_file = fx_bad_digest.root / 'bad-digest-releases.json'
        bad_file.write_text(json.dumps([
            fx_bad_digest.make_release_entry('2.3.0'),
            fx_bad_digest.make_release_entry('2.2.4', digest_override='sha256:' + ('0' * 64)),
        ]))
        r_bad = fx_bad_digest.run(
            'install',
            TEST_VERSION='2.3.0',
            TEST_RELEASES_LIST_FILE=str(bad_file),
        )
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertFalse((fx_bad_digest.root / 'opt/gokapi').exists())

        # Explicit AF_TARGET_VERSION=2.3.0 -> hard refused pre-mutation even when 2.2.4 is in releases list
        fx_pin = GokapiFixture()
        self.addCleanup(fx_pin.close)
        pin_file = fx_pin.root / 'pin-releases.json'
        pin_file.write_text(json.dumps([
            fx_pin.make_release_entry('2.3.0'),
            fx_pin.make_release_entry('2.2.4'),
        ]))
        r_pin = fx_pin.run(
            'install',
            AF_TARGET_VERSION='2.3.0',
            TEST_VERSION='2.3.0',
            TEST_RELEASES_LIST_FILE=str(pin_file),
        )
        self.assertNotEqual(r_pin.returncode, 0)
        self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'useradd', 'systemctl') for c in fx_pin.read_commands()))

    def test_password_rotation_gated_on_installed_and_target_2_2_x_versions(self):
        # Round 4 #2: password rotation requires BOTH installed .af-version and target version in 2.2.x >= 2.2.3
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        self.fx.build_release('2.3.0', goarch='amd64')
        orig_users = self.fx.read_users()

        # 1. Installed 2.2.4 -> Target 2.3.0 with AF_CONFIG_PASS -> refused pre-mutation
        cmd_before = len(self.fx.read_commands())
        r_t1 = self.fx.run(
            'update',
            TEST_VERSION='2.3.0',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotate-to-230-secret',
        )
        self.assertNotEqual(r_t1.returncode, 0)
        self.assertFalse(any(c['cmd'] in ('apt-get', 'systemctl', 'chown') for c in self.fx.read_commands()[cmd_before:]))
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')
        self.assertEqual(self.fx.read_users(), orig_users)

        # 2. Installed 2.2.4 -> Target 2.3.0 with AF_FORCE_PASSWORD_ROTATION=1 -> refused pre-mutation
        cmd_before = len(self.fx.read_commands())
        r_t2 = self.fx.run(
            'update',
            TEST_VERSION='2.3.0',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_FORCE_PASSWORD_ROTATION='1',
            MASTER_PASS='force-rotate-230-secret',
        )
        self.assertNotEqual(r_t2.returncode, 0)
        self.assertFalse(any(c['cmd'] in ('apt-get', 'systemctl', 'chown') for c in self.fx.read_commands()[cmd_before:]))
        self.assertEqual(self.fx.read_users(), orig_users)

        # 3. Installed 2.2.2 -> Target 2.2.4 with rotation -> refused pre-mutation
        (self.fx.root / 'opt/gokapi/.af-version').write_text('2.2.2\n')
        cmd_before = len(self.fx.read_commands())
        r_old_inst = self.fx.run(
            'update',
            TEST_VERSION='2.2.4',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotate-from-222-secret',
        )
        self.assertNotEqual(r_old_inst.returncode, 0)
        self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'systemctl') for c in self.fx.read_commands()[cmd_before:]))
        self.assertEqual(self.fx.read_users(), orig_users)

        # 4. Missing .af-version (e.g. after retained uninstall) -> Target 2.2.4 with rotation -> refused pre-mutation
        #    with a clear message mentioning .af-version missing / retained uninstall / AF_KEEP_EXISTING_SECRETS=1.
        (self.fx.root / 'opt/gokapi/.af-version').unlink()
        cmd_before = len(self.fx.read_commands())
        r_no_ver = self.fx.run(
            'reinstall',
            TEST_VERSION='2.2.4',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotate-missing-ver-secret',
        )
        self.assertNotEqual(r_no_ver.returncode, 0)
        no_ver_msg = (r_no_ver.stdout + r_no_ver.stderr).lower()
        self.assertIn('.af-version is missing', no_ver_msg)
        self.assertIn('retained uninstall', no_ver_msg)
        self.assertIn('af_keep_existing_secrets=1', no_ver_msg)
        self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'systemctl') for c in self.fx.read_commands()[cmd_before:]))
        self.assertEqual(self.fx.read_users(), orig_users)

        # 5. Installed 2.3.0 (upgraded without rotation) -> Target 2.3.0 with rotation -> refused pre-mutation
        (self.fx.root / 'opt/gokapi/.af-version').write_text('2.2.4\n')
        self.assertEqual(self.fx.run('update', TEST_VERSION='2.3.0').returncode, 0)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.3.0')
        cmd_before = len(self.fx.read_commands())
        r_inst_230 = self.fx.run(
            'reinstall',
            TEST_VERSION='2.3.0',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotate-on-230-secret',
        )
        self.assertNotEqual(r_inst_230.returncode, 0)
        self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'systemctl') for c in self.fx.read_commands()[cmd_before:]))
        self.assertEqual(self.fx.read_users(), orig_users)

    def test_short_admin_usernames_deterministically_derived_for_seed_and_rotation(self):
        # Round 4 #3: 1-2 char AetherFlow usernames ("jo", "a") deterministically derive >= 3-char
        # Gokapi admin usernames ("jo-admin", "a-admin"), used for seeding + rotation, logged, and in progress 100.
        for raw_user, expected_user in (('jo', 'jo-admin'), ('a', 'a-admin')):
            with self.subTest(raw_user=raw_user):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                secret = 'short-user-secret-123'
                r1 = fx.run('install', MASTER_USER=raw_user, MASTER_PASS=secret)
                self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

                cfg = fx.read_config()
                self.assertEqual(cfg['Authentication']['Username'], expected_user)
                users = fx.read_users()
                self.assertEqual(len(users), 1)
                expected_hash = hashlib.sha1((secret + cfg['Authentication']['SaltAdmin']).encode('utf-8')).hexdigest()
                self.assertEqual(users[0][1:3], (expected_user, expected_hash))

                # Logged and mentioned in final progress message; password never appears
                log_text = (fx.root / 'var/log/aetherflow/install-gokapi.log').read_text()
                self.assertIn(expected_user, log_text)
                self.assertNotIn(secret, log_text)
                self.assertNotIn(secret, r1.stdout + r1.stderr)
                progress_100 = [l for l in r1.stdout.splitlines() if l.startswith('[PROGRESS:100]')]
                self.assertTrue(progress_100 and expected_user in progress_100[-1], progress_100)

                # Rotation with the same short MASTER_USER looks up derived name consistently
                rotated_secret = 'rotated-short-user-456'
                r2 = fx.run(
                    'reinstall',
                    AF_KEEP_EXISTING_SECRETS='0',
                    AF_CONFIG_PASS=rotated_secret,
                    MASTER_USER=raw_user,
                )
                self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
                expected_rot_hash = hashlib.sha1((rotated_secret + cfg['Authentication']['SaltAdmin']).encode('utf-8')).hexdigest()
                users_after = fx.read_users()
                self.assertEqual(users_after[0][1:3], (expected_user, expected_rot_hash))
                self.assertNotIn(rotated_secret, r2.stdout + r2.stderr)

                # Explicit short AF_CONFIG_USER rename derives deterministically
                rename_target = 'b' if raw_user == 'a' else 'x'
                expected_renamed = f'{rename_target}-admin'
                r3 = fx.run(
                    'reinstall',
                    AF_KEEP_EXISTING_SECRETS='0',
                    AF_CONFIG_USER=rename_target,
                    AF_CONFIG_PASS='renamed-short-user-789',
                )
                self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
                self.assertEqual(fx.read_users()[0][1], expected_renamed)
                self.assertEqual(fx.read_config()['Authentication']['Username'], expected_renamed)
                progress_100_r3 = [l for l in r3.stdout.splitlines() if l.startswith('[PROGRESS:100]')]
                self.assertTrue(progress_100_r3 and expected_renamed in progress_100_r3[-1], progress_100_r3)

    def test_post_stop_empty_or_whitespace_config_refused_for_external_redis_db(self):
        # Round 4 #6: if config.json existed pre-stop (even with Redis external_db=true and no SQLite DB),
        # an empty/whitespace config.json post-stop must be refused and rolled back, never treated as fresh.
        for hook, expected_raw in (('truncate_config', ''), ('whitespace_config', '   \n\t  \n')):
            with self.subTest(hook=hook):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                self.assertEqual(fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
                cfg = fx.read_config()
                cfg['DatabaseUrl'] = 'redis://127.0.0.1:6379/?prefix=gokapi'
                orig_cfg_text = json.dumps(cfg, indent=2) + '\n'
                (fx.root / 'var/lib/gokapi/config/config.json').write_text(orig_cfg_text)
                (fx.root / 'var/lib/gokapi/data/gokapi.sqlite').unlink()

                r_fail = fx.run('update', TEST_VERSION='2.2.4', TEST_STOP_RACE_HOOK=hook)
                self.assertNotEqual(r_fail.returncode, 0, f'Expected failure for {hook} with external Redis DB')
                self.assertIn('existed pre-stop', (r_fail.stdout + r_fail.stderr).lower())
                # stage_app_archive snapshots config.json post-stop, so rollback preserves the
                # post-stop content and NEVER overwrites it with a freshly seeded config.json.
                self.assertEqual((fx.root / 'var/lib/gokapi/config/config.json').read_text(), expected_raw)
                self.assertFalse((fx.root / 'var/lib/gokapi/data/gokapi.sqlite').exists())
                self.assertEqual((fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')

    def test_private_scratch_cleaned_up_on_stage_app_archive_and_readiness_failures(self):
        # Round 4 #7: when AF_JOB_SCRATCH_ROOT is unset, GOKAPI_PRIVATE_SCRATCH must not leak
        # if stage_app_archive fails after replacing the EXIT trap (e.g. systemctl stop fails)
        # OR if a post-stage failure triggers rollback.
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.3').returncode, 0)

        r_stop_fail = self.fx.run(
            'update',
            TEST_VERSION='2.2.4',
            AF_JOB_SCRATCH_ROOT='',
            TEST_FAILURE='stop',
        )
        self.assertNotEqual(r_stop_fail.returncode, 0)
        self.assertEqual(list((self.fx.root / 'var/tmp').glob('gokapi-work-*')), [])
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')

        r_ready_fail = self.fx.run(
            'update',
            TEST_VERSION='2.2.4',
            AF_JOB_SCRATCH_ROOT='',
            TEST_FAILURE='readiness',
        )
        self.assertNotEqual(r_ready_fail.returncode, 0)
        self.assertEqual(list((self.fx.root / 'var/tmp').glob('gokapi-work-*')), [])
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')

    def test_intermediate_dirs_fchmod_0755_under_umask_077_and_fallback_prerelease_asset_mapping(self):
        # Round 4 #8 + Cross-cutting umask 077: newly created intermediate dirs (e.g. /var/lib)
        # must be fchmod'd to 0755 rather than inheriting 0700 from umask 077.
        shutil.rmtree(self.fx.root / 'var/lib')
        r_fresh = self.fx.run('install', TEST_VERSION='2.2.3')
        self.assertEqual(r_fresh.returncode, 0, r_fresh.stdout + r_fresh.stderr)
        self.assertEqual((self.fx.root / 'var/lib').stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.fx.root / 'var/lib/gokapi').stat().st_mode & 0o777, 0o750)

        # Round 4 #4: fallback asset-name comparison maps '-' -> '~' so 2.2.4-rc1 compares < 2.2.4
        # and selects legacy gokapi-linux_amd64.zip when release JSON is unavailable.
        rc_zip = self.fx.build_release('2.2.4-rc1', goarch='amd64', force_legacy=True)
        rc_sha = hashlib.sha256(rc_zip.read_bytes()).hexdigest()
        r_rc = self.fx.run(
            'update',
            AF_TARGET_VERSION='2.2.4-rc1',
            TEST_VERSION='2.2.4-rc1',
            TEST_RELEASE_JSON_EMPTY='1',
            AF_DOWNLOAD_SHA256=rc_sha,
        )
        self.assertEqual(r_rc.returncode, 0, r_rc.stdout + r_rc.stderr)
        curl_urls = [
            next((a for a in c['args'] if a.startswith('http')), '')
            for c in self.fx.read_commands()
            if c['cmd'] == 'curl'
        ]
        self.assertTrue(
            any(u.endswith('/v2.2.4-rc1/gokapi-linux_amd64.zip') for u in curl_urls),
            curl_urls,
        )

    def test_post_stop_auth_method_and_seed_gate_toctou_refused_and_rolled_back(self):
        # Round 5 #1: if Authentication.Method changes 1->0 (or 0->1) or SQLite disappears between
        # pre-stop and post-stop, refuse and roll back instead of rotating/seeding without version gates.
        # 1a. Method 1 -> 0 during stop on update to 2.3.0 with rotation requested
        fx1 = GokapiFixture()
        self.addCleanup(fx1.close)
        self.assertEqual(fx1.run('install', TEST_VERSION='2.2.3').returncode, 0)
        fx1.build_release('2.3.0', goarch='amd64')
        orig_users = fx1.read_users()
        cfg = fx1.read_config()
        cfg['Authentication']['Method'] = 1
        (fx1.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')

        r1 = fx1.run(
            'update',
            TEST_VERSION='2.3.0',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='bypass-version-gate-secret',
            TEST_STOP_RACE_HOOK='auth_method_1_to_0',
        )
        self.assertNotEqual(r1.returncode, 0)
        self.assertIn('authentication.method changed', (r1.stdout + r1.stderr).lower())
        self.assertEqual((fx1.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')
        self.assertEqual(fx1.read_users(), orig_users)

        # 1b. Method 0 -> 1 during stop -> refused and rolled back
        fx2 = GokapiFixture()
        self.addCleanup(fx2.close)
        self.assertEqual(fx2.run('install', TEST_VERSION='2.2.3').returncode, 0)
        r2 = fx2.run('update', TEST_VERSION='2.2.4', TEST_STOP_RACE_HOOK='auth_method_0_to_1')
        self.assertNotEqual(r2.returncode, 0)
        self.assertIn('authentication.method changed', (r2.stdout + r2.stderr).lower())
        self.assertEqual((fx2.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')

        # 1c. SQLite deleted during stop on update to 2.3.0 (pre-stop fresh-seed gate NOT passed) -> refused and rolled back
        fx3 = GokapiFixture()
        self.addCleanup(fx3.close)
        self.assertEqual(fx3.run('install', TEST_VERSION='2.2.4').returncode, 0)
        fx3.build_release('2.3.0', goarch='amd64')
        r3 = fx3.run('update', TEST_VERSION='2.3.0', TEST_STOP_RACE_HOOK='delete_sqlite')
        self.assertNotEqual(r3.returncode, 0)
        self.assertIn('fresh-seed gate', (r3.stdout + r3.stderr).lower())
        self.assertEqual((fx3.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')

    def test_untrusted_admin_username_sanitized_in_logs_and_progress_output(self):
        # Round 5 #2: service-writable config/DB usernames containing newlines, forged progress/AF_* lines,
        # or oversized strings must be replaced with a placeholder when logged or printed in [PROGRESS:100].
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)

        for label, evil_name in (
            ('newline_forged_progress', 'evil\n[PROGRESS:99] FORGED\nAF_STATUS=pwned'),
            ('huge_name', 'a' * 200000),
        ):
            with self.subTest(case=label):
                cfg = self.fx.read_config()
                cfg['Authentication']['Username'] = evil_name
                (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
                log_path = self.fx.root / 'var/log/aetherflow/install-gokapi.log'
                log_path.write_text('')

                r = self.fx.run('update', TEST_VERSION='2.2.4')
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                combined = r.stdout + r.stderr
                log_text = log_path.read_text()
                self.assertNotIn('[PROGRESS:99] FORGED', combined)
                self.assertNotIn('AF_STATUS=pwned', combined)
                self.assertNotIn('[PROGRESS:99] FORGED', log_text)
                self.assertNotIn('AF_STATUS=pwned', log_text)
                progress_100 = [l for l in r.stdout.splitlines() if l.startswith('[PROGRESS:100]')]
                self.assertTrue(progress_100 and '<custom>' in progress_100[-1], progress_100)
                self.assertIn('Configured Gokapi admin user: <custom>', log_text)

        # Also verify newline-containing Users.Name read from SQLite during rotation is sanitized
        conn = sqlite3.connect(self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite')
        conn.execute("UPDATE Users SET Name = ? WHERE Userlevel = 0", ('dbuser\nAF_INJECT=1\n[PROGRESS:88] fake',))
        conn.commit()
        conn.close()
        log_path = self.fx.root / 'var/log/aetherflow/install-gokapi.log'
        log_path.write_text('')
        r_rot = self.fx.run(
            'reinstall',
            TEST_VERSION='2.2.4',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotate-evil-db-name-123',
        )
        self.assertEqual(r_rot.returncode, 0, r_rot.stdout + r_rot.stderr)
        self.assertNotIn('AF_INJECT=1', r_rot.stdout + r_rot.stderr + log_path.read_text())
        self.assertNotIn('[PROGRESS:88] fake', r_rot.stdout + r_rot.stderr + log_path.read_text())
        progress_100_rot = [l for l in r_rot.stdout.splitlines() if l.startswith('[PROGRESS:100]')]
        self.assertTrue(progress_100_rot and '<custom>' in progress_100_rot[-1], progress_100_rot)

    def test_existing_config_with_missing_or_empty_sqlite_syncs_config_username(self):
        # Round 5 #3: when config.json already exists alongside a missing or 0-byte SQLite DB,
        # seeding a new SuperAdmin row must sync config.json Authentication.Username to that name.
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        db_file = self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite'

        # Case A: missing SQLite + <3-char Authentication.Username ("jo") in config.json
        cfg = self.fx.read_config()
        cfg['Authentication']['Username'] = 'jo'
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
        db_file.unlink()

        r1 = self.fx.run('reinstall', TEST_VERSION='2.2.4', MASTER_USER='jo', MASTER_PASS='sync-short-secret-123')
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
        self.assertEqual(self.fx.read_users()[0][1], 'jo-admin')
        self.assertEqual(self.fx.read_config()['Authentication']['Username'], 'jo-admin')

        # Case B: 0-byte empty SQLite + stale Authentication.Username in config.json
        cfg = self.fx.read_config()
        cfg['Authentication']['Username'] = 'staleadmin'
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
        db_file.write_bytes(b'')

        r2 = self.fx.run('reinstall', TEST_VERSION='2.2.4', MASTER_USER='FreshAdmin', MASTER_PASS='sync-empty-secret-456')
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(self.fx.read_users()[0][1], 'freshadmin')
        self.assertEqual(self.fx.read_config()['Authentication']['Username'], 'freshadmin')

    def test_empty_config_refused_on_installed_system_even_without_default_db(self):
        # Round 5 #4: empty or whitespace-only config.json on an installed system (lock or .af-version exists)
        # must be refused pre-mutation even when the default SQLite DB does not exist (e.g. Redis backend).
        for mode in ('redis_both_markers', 'lock_only', 'version_only'):
            for payload in ('', '   \n\t \n', None):
                with self.subTest(mode=mode, payload=repr(payload)):
                    fx = GokapiFixture()
                    self.addCleanup(fx.close)
                    self.assertEqual(fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
                    (fx.root / 'var/lib/gokapi/data/gokapi.sqlite').unlink()
                    if payload is None:
                        # Missing config.json (lead fix after the round-5 audit).
                        (fx.root / 'var/lib/gokapi/config/config.json').unlink()
                    else:
                        (fx.root / 'var/lib/gokapi/config/config.json').write_text(payload)
                    if mode == 'lock_only':
                        (fx.root / 'opt/gokapi/.af-version').unlink()
                    elif mode == 'version_only':
                        (fx.root / 'install/.gokapi.lock').unlink()
                    cmd_before = len(fx.read_commands())

                    r = fx.run('update', TEST_VERSION='2.2.4')
                    self.assertNotEqual(r.returncode, 0, f'Expected refusal for {mode} payload={payload!r}')
                    self.assertIn('already-installed', (r.stdout + r.stderr).lower())
                    self.assertEqual(len(fx.read_commands()), cmd_before)
                    self.assertFalse((fx.root / 'var/lib/gokapi/data/gokapi.sqlite').exists())

    def test_database_url_requires_exact_lowercase_scheme(self):
        # Round 5 #5: upstream strings.TrimPrefix is case-sensitive; require exact lowercase sqlite:// or redis://.
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        for bad_url in (
            'SQLite://data/gokapi.sqlite',
            'SQLITE://data/gokapi.sqlite',
            'Redis://127.0.0.1:6379/?prefix=gokapi',
            'REDIS://127.0.0.1:6379/?prefix=gokapi',
        ):
            with self.subTest(database_url=bad_url):
                cfg = self.fx.read_config()
                cfg['DatabaseUrl'] = bad_url
                (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
                cmd_before = len(self.fx.read_commands())
                r = self.fx.run('update', TEST_VERSION='2.2.4')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for DatabaseUrl={bad_url}')
                self.assertIn('unsupported databaseurl scheme', (r.stdout + r.stderr).lower())
                self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'systemctl') for c in self.fx.read_commands()[cmd_before:]))

    def test_zero_user_sqlite_db_recovery_and_schema_gating(self):
        # Round 6 #1: a non-empty v14 SQLite DB with zero Users (recreated by Gokapi after deletion ->
        # "No user found" crash loop) must be repaired by seeding a SuperAdmin while preserving config.json salts;
        # a DB with >=1 user must stay untouched; unknown schema versions must be refused pre-mutation.
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        cfg_before = self.fx.read_config()
        orig_salt_admin = cfg_before['Authentication']['SaltAdmin']
        orig_salt_files = cfg_before['Authentication']['SaltFiles']
        db_file = self.fx.root / 'var/lib/gokapi/data/gokapi.sqlite'

        # 1. Zero-user v14 DB -> seeded on update (even with default AF_KEEP_EXISTING_SECRETS=1), service ready
        conn = sqlite3.connect(db_file)
        conn.execute('DELETE FROM Users')
        conn.commit()
        conn.execute('PRAGMA wal_checkpoint(TRUNCATE);')
        conn.close()
        self.assertEqual(self.fx.read_users(), [])

        r_seed = self.fx.run(
            'update',
            TEST_VERSION='2.2.4',
            MASTER_USER='RecoveredAdmin',
            MASTER_PASS='recovered-secret-123',
        )
        self.assertEqual(r_seed.returncode, 0, r_seed.stdout + r_seed.stderr)
        cfg_after = self.fx.read_config()
        self.assertEqual(cfg_after['Authentication']['SaltAdmin'], orig_salt_admin)
        self.assertEqual(cfg_after['Authentication']['SaltFiles'], orig_salt_files)
        self.assertEqual(cfg_after['Authentication']['Username'], 'recoveredadmin')
        expected_hash = hashlib.sha1(('recovered-secret-123' + orig_salt_admin).encode('utf-8')).hexdigest()
        users = self.fx.read_users()
        self.assertEqual(len(users), 1)
        self.assertEqual(users[0][1:], ('recoveredadmin', expected_hash, 511, 0, 0))
        self.assertTrue((self.fx.root / 'install/.gokapi.lock').exists())
        self.assertTrue((self.fx.root / 'systemd-state/af-gokapi.active').exists())

        # 2. DB with one user -> completely untouched on update
        r_untouched = self.fx.run(
            'update',
            TEST_VERSION='2.2.4',
            MASTER_USER='OtherAdmin',
            MASTER_PASS='other-secret-456',
        )
        self.assertEqual(r_untouched.returncode, 0, r_untouched.stdout + r_untouched.stderr)
        self.assertEqual(self.fx.read_users(), users)
        self.assertEqual(self.fx.read_config()['Authentication']['Username'], 'recoveredadmin')

        # 2b. Populated DB with user_version=15: normal update to 2.3.0 succeeds untouched,
        #     while password rotation is refused pre-mutation by PRAGMA user_version == 14 gate.
        self.fx.build_release('2.3.0', goarch='amd64')
        conn = sqlite3.connect(db_file)
        conn.execute('PRAGMA user_version = 15;')
        conn.commit()
        conn.close()
        cmd_before = len(self.fx.read_commands())
        r_rot_v15 = self.fx.run(
            'reinstall',
            TEST_VERSION='2.2.4',
            AF_KEEP_EXISTING_SECRETS='0',
            AF_CONFIG_PASS='rotate-v15-secret',
        )
        self.assertNotEqual(r_rot_v15.returncode, 0)
        self.assertIn('v14', (r_rot_v15.stdout + r_rot_v15.stderr).lower())
        self.assertFalse(
            any(c['cmd'] in ('apt-get', 'curl', 'systemctl', 'chown') for c in self.fx.read_commands()[cmd_before:])
        )

        r_upg_v15 = self.fx.run('update', TEST_VERSION='2.3.0')
        self.assertEqual(r_upg_v15.returncode, 0, r_upg_v15.stdout + r_upg_v15.stderr)
        self.assertEqual(self.fx.read_users(), users)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.3.0')

        # 3. Unknown schema version on zero-user DB -> refused pre-mutation (no sidecars created)
        for bad_uv in (0, 13, 15):
            with self.subTest(bad_user_version=bad_uv):
                fx_uv = GokapiFixture()
                self.addCleanup(fx_uv.close)
                self.assertEqual(fx_uv.run('install', TEST_VERSION='2.2.4').returncode, 0)
                uv_db = fx_uv.root / 'var/lib/gokapi/data/gokapi.sqlite'
                c = sqlite3.connect(uv_db)
                c.execute('DELETE FROM Users')
                c.execute(f'PRAGMA user_version = {bad_uv};')
                c.commit()
                c.execute('PRAGMA wal_checkpoint(TRUNCATE);')
                c.close()
                for suffix in ('-wal', '-shm', '-journal'):
                    (fx_uv.root / f'var/lib/gokapi/data/gokapi.sqlite{suffix}').unlink(missing_ok=True)
                cmd_before = len(fx_uv.read_commands())
                r_bad_uv = fx_uv.run('update', TEST_VERSION='2.2.4')
                self.assertNotEqual(r_bad_uv.returncode, 0, f'Expected refusal for zero-user DB user_version={bad_uv}')
                self.assertIn('unsupported schema version', (r_bad_uv.stdout + r_bad_uv.stderr).lower())
                self.assertEqual(len(fx_uv.read_commands()), cmd_before)
                self.assertFalse((fx_uv.root / 'var/lib/gokapi/data/gokapi.sqlite-wal').exists())
                self.assertFalse((fx_uv.root / 'var/lib/gokapi/data/gokapi.sqlite-shm').exists())

        # 3b. Non-empty DB missing Users table -> refused pre-mutation
        fx_notbl = GokapiFixture()
        self.addCleanup(fx_notbl.close)
        self.assertEqual(fx_notbl.run('install', TEST_VERSION='2.2.4').returncode, 0)
        notbl_db = fx_notbl.root / 'var/lib/gokapi/data/gokapi.sqlite'
        c = sqlite3.connect(notbl_db)
        c.execute('DROP TABLE Users')
        c.commit()
        c.execute('PRAGMA wal_checkpoint(TRUNCATE);')
        c.close()
        cmd_before = len(fx_notbl.read_commands())
        r_notbl = fx_notbl.run('update', TEST_VERSION='2.2.4')
        self.assertNotEqual(r_notbl.returncode, 0)
        self.assertEqual(len(fx_notbl.read_commands()), cmd_before)

        # 4. Zero-user v14 DB with target version outside 2.2.x -> refused pre-mutation (version-gated like rotation)
        fx_gate = GokapiFixture()
        self.addCleanup(fx_gate.close)
        self.assertEqual(fx_gate.run('install', TEST_VERSION='2.2.4').returncode, 0)
        fx_gate.build_release('2.3.0', goarch='amd64')
        c = sqlite3.connect(fx_gate.root / 'var/lib/gokapi/data/gokapi.sqlite')
        c.execute('DELETE FROM Users')
        c.commit()
        c.close()
        cmd_before = len(fx_gate.read_commands())
        r_gate = fx_gate.run('update', TEST_VERSION='2.3.0')
        self.assertNotEqual(r_gate.returncode, 0)
        self.assertIn('outside the supported 2.2.x', (r_gate.stdout + r_gate.stderr).lower())
        self.assertFalse(any(c['cmd'] in ('apt-get', 'systemctl', 'chown') for c in fx_gate.read_commands()[cmd_before:]))

        # 5. Post-stop TOCTOU: user appears before service stop -> refused & rolled back without touching new user
        fx_race = GokapiFixture()
        self.addCleanup(fx_race.close)
        self.assertEqual(fx_race.run('install', TEST_VERSION='2.2.3').returncode, 0)
        c = sqlite3.connect(fx_race.root / 'var/lib/gokapi/data/gokapi.sqlite')
        c.execute('DELETE FROM Users')
        c.commit()
        c.close()
        r_race = fx_race.run('update', TEST_VERSION='2.2.4', TEST_STOP_RACE_HOOK='insert_user_during_stop')
        self.assertNotEqual(r_race.returncode, 0)
        self.assertIn('no longer empty', (r_race.stdout + r_race.stderr).lower())
        self.assertEqual((fx_race.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')
        race_users = fx_race.read_users()
        self.assertEqual(len(race_users), 1)
        self.assertEqual(race_users[0][1], 'raceuser')

    def test_zero_user_uncheckpointed_wal_and_transient_inspection_failure(self):
        # Lead r6b: Gokapi exits via os.Exit after "No user found" without closing the DB, so the
        # zero-user state can live only in an un-checkpointed WAL. The pre-stop inspection must read it
        # through the private copy. An unreadable database is a transient inspection failure: a plain
        # keep-secrets update warns and continues, while password rotation is still refused pre-mutation.
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        data = self.fx.root / 'var/lib/gokapi/data'
        db_file = data / 'gokapi.sqlite'
        script = (
            "import os, sqlite3, sys\n"
            "c = sqlite3.connect(sys.argv[1])\n"
            "c.execute('PRAGMA journal_mode=WAL')\n"
            "c.execute('PRAGMA wal_autocheckpoint=0')\n"
            "c.execute('DELETE FROM Users')\n"
            "c.execute(\"INSERT INTO Sessions (Id, RenewAt, ValidUntil, UserId) VALUES ('stale-session', 0, 9999999999, 1)\")\n"
            "c.execute(\"INSERT INTO ApiKeys (Id, FriendlyName, LastUsed, Permissions, UserId, PublicId, UploadRequestId) VALUES ('stale-key', 'k', 0, 0, 1, 'pub-stale', '')\")\n"
            "c.execute(\"INSERT INTO E2EConfig (Config, UserId) VALUES (x'00', 1)\")\n"
            "c.execute(\"INSERT INTO UploadRequests (id, name, userid, expiry, maxFiles, maxSize, creation, apiKey, note) VALUES ('req-1', 'r', 7, 0, 0, 0, 0, 'req-key', '')\")\n"
            "c.commit()\n"
            "os._exit(0)\n"
        )
        subprocess.run([sys.executable, '-I', '-c', script, str(db_file)], check=True)
        self.assertGreater((data / 'gokapi.sqlite-wal').stat().st_size, 0)
        ro = sqlite3.connect(f'file:{db_file}?mode=ro&immutable=1', uri=True)
        try:
            self.assertEqual(ro.execute('SELECT COUNT(*) FROM Users').fetchone()[0], 1)
        finally:
            ro.close()

        r_seed = self.fx.run(
            'update', TEST_VERSION='2.2.4', MASTER_USER='WalRecovered', MASTER_PASS='wal-recovered-123'
        )
        self.assertEqual(r_seed.returncode, 0, r_seed.stdout + r_seed.stderr)
        users = self.fx.read_users()
        self.assertEqual(len(users), 1)
        self.assertEqual(users[0][1], 'walrecovered')
        self.assertEqual(list(self.fx.root.glob('**/gokapi-ro-*')), [])
        # Lead r8 / Round 10: per-user rows are left in place here (on first start after recovery,
        # upstream deletes orphaned ApiKeys and UploadRequests including files uploaded through
        # them via FileServing.go cleanInvalidFileRequests, while E2EConfig orphans stay unused and
        # regular uploads are kept); the new SuperAdmin gets an Id above every referenced Id.
        self.assertGreater(users[0][0], 7)
        chk = sqlite3.connect(db_file)
        try:
            self.assertEqual(chk.execute('SELECT COUNT(*) FROM Sessions').fetchone()[0], 0)
            self.assertEqual(chk.execute('SELECT COUNT(*) FROM ApiKeys').fetchone()[0], 1)
            self.assertEqual(chk.execute('SELECT COUNT(*) FROM E2EConfig').fetchone()[0], 1)
            self.assertEqual(chk.execute('SELECT COUNT(*) FROM UploadRequests').fetchone()[0], 1)
            self.assertEqual(
                chk.execute('SELECT COUNT(*) FROM ApiKeys WHERE UserId = ?', (users[0][0],)).fetchone()[0], 0
            )
        finally:
            chk.close()
        inspect_dir = self.fx.root / 'var/lib/af-gokapi-inspect'
        self.assertTrue(inspect_dir.is_dir())
        self.assertEqual(inspect_dir.stat().st_mode & 0o777, 0o700)

        # Unreadable database: plain update warns and continues; the database is left untouched.
        fx_bad = GokapiFixture()
        self.addCleanup(fx_bad.close)
        self.assertEqual(fx_bad.run('install', TEST_VERSION='2.2.4').returncode, 0)
        bad_db = fx_bad.root / 'var/lib/gokapi/data/gokapi.sqlite'
        for suffix in ('-wal', '-shm', '-journal'):
            side = bad_db.with_name(bad_db.name + suffix)
            if side.exists():
                side.unlink()
        bad_db.write_bytes(b'this is not a sqlite database' * 64)
        r_plain = fx_bad.run('update', TEST_VERSION='2.2.4')
        out_plain = r_plain.stdout + r_plain.stderr
        self.assertEqual(r_plain.returncode, 0, out_plain)
        self.assertIn('could not inspect', out_plain.lower())
        self.assertEqual(bad_db.read_bytes(), b'this is not a sqlite database' * 64)

        cmd_before = len(fx_bad.read_commands())
        r_rot = fx_bad.run(
            'reinstall', TEST_VERSION='2.2.4', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='rotate-bad-db-123'
        )
        self.assertNotEqual(r_rot.returncode, 0)
        rot_out = r_rot.stdout + r_rot.stderr
        self.assertIn('could not be inspected', rot_out)
        self.assertIn('not a database', rot_out.lower())
        self.assertNotIn('while gokapi was running', rot_out.lower())
        self.assertFalse(
            any(c['cmd'] in ('apt-get', 'systemctl', 'chown') for c in fx_bad.read_commands()[cmd_before:])
        )

    @staticmethod
    def _install_python_hook(fx, marker, prelude):
        """Wrap mock-bin/python3 so stdin scripts containing `marker` run `prelude` before exec()."""
        wrapper = fx.root / 'mock-bin' / 'python3'
        wrapper.write_text(
            f'#!{sys.executable}\n'
            'import os, subprocess, sys\n'
            'args = sys.argv[1:]\n'
            'if len(args) >= 2 and args[0] == "-I" and args[1] == "-":\n'
            '    code = sys.stdin.read()\n'
            f'    if {marker!r} in code:\n'
            '        sys.argv = ["-", *args[2:]]\n'
            '        ns = {"__name__": "__main__"}\n'
            f'        exec({prelude!r}, ns)\n'
            '        exec(compile(code, "<stdin>", "exec"), ns)\n'
            '        sys.exit(0)\n'
            '    pass_fds = ()\n'
            '    try:\n'
            '        os.fstat(3)\n'
            '        pass_fds = (3,)\n'
            '    except OSError:\n'
            '        pass\n'
            f'    p = subprocess.run([{sys.executable!r}, *args], input=code, text=True, pass_fds=pass_fds)\n'
            '    sys.exit(p.returncode)\n'
            f'os.execv({sys.executable!r}, [{sys.executable!r}, *args])\n'
        )
        wrapper.chmod(0o755)

    def test_scratch_root_trailing_slash_accepted_and_dotdot_refused(self):
        # Lead r7 / Round 10 #1: AF_JOB_SCRATCH_ROOT trailing slashes are stripped (no '//' in TMP_STAGE),
        # '.'/'..' components are refused, and all existing components (including symlink owners and targets)
        # are validated BEFORE creating any missing directories.
        scratch = self.fx.root / 'tmp/scratch-slash'
        r_ok = self.fx.run('install', TEST_VERSION='2.2.4', AF_JOB_SCRATCH_ROOT=str(scratch) + '//')
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        scratch_args = [
            a for c in self.fx.read_commands() for a in c.get('args', [])
            if isinstance(a, str) and a.startswith(str(scratch)) and 'gokapi-' in a
        ]
        self.assertTrue(scratch_args, 'expected download paths under the scratch root')
        self.assertFalse([a for a in scratch_args if '//' in a], scratch_args)

        fx_bad = GokapiFixture()
        self.addCleanup(fx_bad.close)
        r_bad = fx_bad.run('install', TEST_VERSION='2.2.4', AF_JOB_SCRATCH_ROOT=str(fx_bad.root / 'tmp/../tmp/x'))
        self.assertNotEqual(r_bad.returncode, 0)
        self.assertIn('Refusing unsafe AF_JOB_SCRATCH_ROOT', r_bad.stdout + r_bad.stderr)
        self.assertFalse((fx_bad.root / 'install/.gokapi.lock').exists())

        fx_ww = GokapiFixture()
        self.addCleanup(fx_ww.close)
        ww = fx_ww.root / 'tmp/world-writable-scratch'
        ww.mkdir(parents=True)
        ww.chmod(0o777)
        r_ww = fx_ww.run('install', TEST_VERSION='2.2.4', AF_JOB_SCRATCH_ROOT=str(ww))
        self.assertNotEqual(r_ww.returncode, 0)
        ww_out = r_ww.stdout + r_ww.stderr
        self.assertIn('it must be owned by uid', ww_out)
        self.assertIn('not group/world-writable', ww_out)
        self.assertFalse((fx_ww.root / 'install/.gokapi.lock').exists())

        # Lead r8 / Round 10 #1: a non-sticky group/world-writable ancestor is refused BEFORE creating <anc>/scratch.
        fx_anc = GokapiFixture()
        self.addCleanup(fx_anc.close)
        anc = fx_anc.root / 'tmp/open-ancestor'
        anc.mkdir(parents=True)
        anc.chmod(0o777)
        self.addCleanup(anc.chmod, 0o755)
        r_anc = fx_anc.run('install', TEST_VERSION='2.2.4', AF_JOB_SCRATCH_ROOT=str(anc / 'scratch'))
        self.assertNotEqual(r_anc.returncode, 0)
        self.assertIn('not group/world-writable unless sticky', r_anc.stdout + r_anc.stderr)
        self.assertFalse((anc / 'scratch').exists(), 'must not create leaf under refused ancestor')
        self.assertFalse((fx_anc.root / 'install/.gokapi.lock').exists())

        # Round 10 #1: a foreign-owned symlink ancestor is refused BEFORE creating anything.
        fx_sym = GokapiFixture()
        self.addCleanup(fx_sym.close)
        sym_target = fx_sym.root / 'tmp/sym-target'
        sym_target.mkdir(parents=True)
        sym_target.chmod(0o755)
        sym_anc = fx_sym.root / 'tmp/foreign-sym-anc'
        sym_anc.symlink_to(sym_target)
        foreign_uid = 65534 if os.geteuid() != 65534 else 65533
        self._install_python_hook(
            fx_sym,
            'check_ancestor_dir',
            f'import os\n'
            f'_real_lstat = os.lstat\n'
            f'def _fake_lstat(path, *, dir_fd=None):\n'
            f'    st = _real_lstat(path, dir_fd=dir_fd)\n'
            f'    if path == "foreign-sym-anc":\n'
            f'        vals = list(st)\n'
            f'        vals[4] = {foreign_uid}\n'
            f'        return os.stat_result(vals)\n'
            f'    return st\n'
            f'os.lstat = _fake_lstat\n',
        )
        r_sym = fx_sym.run('install', TEST_VERSION='2.2.4', AF_JOB_SCRATCH_ROOT=str(sym_anc / 'scratch'))
        self.assertNotEqual(r_sym.returncode, 0)
        sym_out = r_sym.stdout + r_sym.stderr
        self.assertIn('symlink component', sym_out)
        self.assertIn('must be owned by root or uid', sym_out)
        self.assertFalse((sym_target / 'scratch').exists(), 'must not create leaf via foreign symlink')
        self.assertFalse((fx_sym.root / 'install/.gokapi.lock').exists())

        # Round 10 #1: an EUID-owned symlink ancestor pointing to a safe 0755 dir succeeds, while
        # one pointing to a 0777 non-sticky dir is refused without creating the leaf.
        fx_sym_ok = GokapiFixture()
        self.addCleanup(fx_sym_ok.close)
        ok_target = fx_sym_ok.root / 'tmp/safe-sym-target'
        ok_target.mkdir(parents=True)
        ok_target.chmod(0o755)
        ok_link = fx_sym_ok.root / 'tmp/safe-sym-link'
        ok_link.symlink_to(ok_target)
        r_sym_ok = fx_sym_ok.run('install', TEST_VERSION='2.2.4', AF_JOB_SCRATCH_ROOT=str(ok_link / 'nested/scratch'))
        self.assertEqual(r_sym_ok.returncode, 0, r_sym_ok.stdout + r_sym_ok.stderr)
        self.assertTrue((ok_target / 'nested/scratch').is_dir())
        self.assertEqual((ok_target / 'nested/scratch').stat().st_mode & 0o777, 0o700)

        fx_sym_bad_target = GokapiFixture()
        self.addCleanup(fx_sym_bad_target.close)
        bad_target = fx_sym_bad_target.root / 'tmp/open-sym-target'
        bad_target.mkdir(parents=True)
        bad_target.chmod(0o777)
        self.addCleanup(bad_target.chmod, 0o755)
        bad_link = fx_sym_bad_target.root / 'tmp/open-sym-link'
        bad_link.symlink_to(bad_target)
        r_sym_bad = fx_sym_bad_target.run('install', TEST_VERSION='2.2.4', AF_JOB_SCRATCH_ROOT=str(bad_link / 'scratch'))
        self.assertNotEqual(r_sym_bad.returncode, 0)
        self.assertIn('not group/world-writable unless sticky', r_sym_bad.stdout + r_sym_bad.stderr)
        self.assertFalse((bad_target / 'scratch').exists())

        # Leaf symlink itself is refused.
        fx_sym_leaf = GokapiFixture()
        self.addCleanup(fx_sym_leaf.close)
        leaf_target = fx_sym_leaf.root / 'tmp/leaf-target'
        leaf_target.mkdir(parents=True)
        leaf_target.chmod(0o700)
        leaf_link = fx_sym_leaf.root / 'tmp/leaf-link'
        leaf_link.symlink_to(leaf_target)
        r_leaf = fx_sym_leaf.run('install', TEST_VERSION='2.2.4', AF_JOB_SCRATCH_ROOT=str(leaf_link))
        self.assertNotEqual(r_leaf.returncode, 0)
        self.assertIn('leaf must not be a symlink', r_leaf.stdout + r_leaf.stderr)

    def test_retained_uninstall_receipt_refuses_missing_or_empty_config_without_default_db(self):
        # Round 6 #2: after a retained uninstall, lock and /opt/gokapi are gone, leaving /install/.gokapi.retained.
        # With Redis or a custom SQLite filename (no default gokapi.sqlite), a missing/empty/whitespace config.json
        # must still be refused pre-mutation so reinstall cannot silently re-seed a new instance.
        for payload in (None, '', '   \n\t \n'):
            with self.subTest(payload=repr(payload)):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                self.assertEqual(fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
                (fx.root / 'var/lib/gokapi/data/gokapi.sqlite').unlink()
                (fx.root / 'var/lib/gokapi/data/custom-db.sqlite').write_bytes(b'custom-state')

                r_rem = fx.run('remove', DELETE_DATA='false')
                self.assertEqual(r_rem.returncode, 0, r_rem.stdout + r_rem.stderr)
                self.assertFalse((fx.root / 'install/.gokapi.lock').exists())
                self.assertFalse((fx.root / 'opt/gokapi').exists())
                self.assertTrue((fx.root / 'install/.gokapi.retained').exists())

                cfg_file = fx.root / 'var/lib/gokapi/config/config.json'
                if payload is None:
                    cfg_file.unlink()
                else:
                    cfg_file.write_text(payload)

                cmd_before = len(fx.read_commands())
                r_reinstall = fx.run('install', TEST_VERSION='2.2.4')
                self.assertNotEqual(r_reinstall.returncode, 0, f'Expected refusal after retained uninstall for payload={payload!r}')
                msg = (r_reinstall.stdout + r_reinstall.stderr).lower()
                self.assertIn('already-installed', msg)
                self.assertIn('retained', msg)
                self.assertEqual(len(fx.read_commands()), cmd_before)
                self.assertFalse((fx.root / 'var/lib/gokapi/data/gokapi.sqlite').exists())

        # Full purge (DELETE_DATA=true) removes .gokapi.retained so a subsequent fresh install succeeds
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        self.assertEqual(self.fx.run('remove', DELETE_DATA='false').returncode, 0)
        self.assertTrue((self.fx.root / 'install/.gokapi.retained').exists())
        self.assertEqual(self.fx.run('remove', DELETE_DATA='true').returncode, 0)
        self.assertFalse((self.fx.root / 'install/.gokapi.retained').exists())
        r_fresh = self.fx.run('install', TEST_VERSION='2.2.4')
        self.assertEqual(r_fresh.returncode, 0, r_fresh.stdout + r_fresh.stderr)

    def test_empty_or_missing_database_url_refused_pre_mutation_and_post_stop(self):
        # Round 6 #3: upstream ParseUrl("") fails with "dbUrl is empty"; refuse empty/missing DatabaseUrl
        # both pre-mutation and post-stop instead of treating it as default SQLite.
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
        orig_cfg = self.fx.read_config()

        for case_name, db_val in (('empty', ''), ('whitespace', '   \t '), ('null', None), ('missing', '__MISSING__')):
            with self.subTest(pre_stop_case=case_name):
                cfg = dict(orig_cfg)
                if db_val == '__MISSING__':
                    cfg.pop('DatabaseUrl', None)
                else:
                    cfg['DatabaseUrl'] = db_val
                (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(cfg, indent=2) + '\n')
                cmd_before = len(self.fx.read_commands())
                r = self.fx.run('update', TEST_VERSION='2.2.4')
                self.assertNotEqual(r.returncode, 0, f'Expected refusal for DatabaseUrl case={case_name}')
                msg = (r.stdout + r.stderr).lower()
                self.assertIn('databaseurl', msg)
                self.assertIn('empty', msg)
                self.assertFalse(any(c['cmd'] in ('apt-get', 'curl', 'systemctl') for c in self.fx.read_commands()[cmd_before:]))

        # Restore valid config, then test post-stop TOCTOU where DatabaseUrl becomes empty during stop
        (self.fx.root / 'var/lib/gokapi/config/config.json').write_text(json.dumps(orig_cfg, indent=2) + '\n')
        r_race = self.fx.run('update', TEST_VERSION='2.2.4', TEST_STOP_RACE_HOOK='empty_dburl')
        self.assertNotEqual(r_race.returncode, 0)
        msg = (r_race.stdout + r_race.stderr).lower()
        self.assertIn('databaseurl', msg)
        self.assertIn('empty', msg)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')

    def test_fallback_selector_and_resolver_prefer_digested_asset_consistently(self):
        # Round 6 #4: a release with a digestless versioned asset + a digested legacy asset must be handled
        # consistently by selector and resolver (picking the digested legacy asset, never failing at download time).
        self.fx.build_release('2.3.0', goarch='amd64')
        self.fx.build_release('2.2.5', goarch='amd64', force_legacy=False)
        legacy_zip = self.fx.build_release('2.2.5', goarch='amd64', force_legacy=True)
        legacy_digest = 'sha256:' + hashlib.sha256(legacy_zip.read_bytes()).hexdigest()

        mixed_rel_225 = {
            'tag_name': 'v2.2.5',
            'draft': False,
            'prerelease': False,
            'assets': [
                {
                    'name': 'gokapi-2.2.5_linux-amd64.zip',
                    'browser_download_url': 'https://github.com/Forceu/Gokapi/releases/download/v2.2.5/gokapi-2.2.5_linux-amd64.zip',
                },
                {
                    'name': 'gokapi-linux_amd64.zip',
                    'browser_download_url': 'https://github.com/Forceu/Gokapi/releases/download/v2.2.5/gokapi-linux_amd64.zip',
                    'digest': legacy_digest,
                },
            ],
        }
        releases_file = self.fx.root / 'mixed-assets-releases.json'
        releases_file.write_text(json.dumps([
            self.fx.make_release_entry('2.3.0'),
            mixed_rel_225,
            self.fx.make_release_entry('2.2.4'),
        ]))

        r_fb = self.fx.run(
            'install',
            TEST_VERSION='2.3.0',
            TEST_RELEASES_LIST_FILE=str(releases_file),
        )
        self.assertEqual(r_fb.returncode, 0, r_fb.stdout + r_fb.stderr)
        self.assertEqual((self.fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.5')
        curl_urls = [
            next((a for a in c['args'] if a.startswith('http')), '')
            for c in self.fx.read_commands()
            if c['cmd'] == 'curl'
        ]
        self.assertTrue(any(u.endswith('/v2.2.5/gokapi-linux_amd64.zip') for u in curl_urls), curl_urls)
        self.assertFalse(any(u.endswith('/v2.2.5/gokapi-2.2.5_linux-amd64.zip') for u in curl_urls), curl_urls)

        # Direct single-release path (no fallback): resolver also picks the digested legacy asset
        fx_direct = GokapiFixture()
        self.addCleanup(fx_direct.close)
        fx_direct.build_release('2.2.5', goarch='amd64', force_legacy=False)
        fx_direct.build_release('2.2.5', goarch='amd64', force_legacy=True)
        r_direct = fx_direct.run(
            'install',
            TEST_VERSION='2.2.5',
            AF_TARGET_VERSION='2.2.5',
            TEST_MIXED_DIGEST_ASSETS='1',
        )
        self.assertEqual(r_direct.returncode, 0, r_direct.stdout + r_direct.stderr)
        self.assertEqual((fx_direct.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.5')
        direct_urls = [
            next((a for a in c['args'] if a.startswith('http')), '')
            for c in fx_direct.read_commands()
            if c['cmd'] == 'curl'
        ]
        self.assertTrue(any(u.endswith('/v2.2.5/gokapi-linux_amd64.zip') for u in direct_urls), direct_urls)

    def test_api_error_temp_files_cleaned_up_inside_scratch_on_sigterm(self):
        # Round 6 #5: _err_file/_py_err_file in gokapi_select_supported_release_from_api must live
        # inside the managed scratch dir and be cleaned up on SIGTERM without leaving orphans.
        import time as _time
        for scratch_override in ('', str(self.fx.root / 'tmp/custom-scratch')):
            with self.subTest(scratch_root=scratch_override or '<private>'):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                fx.build_release('2.3.0', goarch='amd64')
                src = (ROOT / 'packages/package/install/installpackage-gokapi').read_text()
                script_path = fx.root / 'packages/package/install/installpackage-gokapi'
                script_path.parent.mkdir(parents=True, exist_ok=True)
                script_path.write_text(fx.rewrite(src))
                script_path.chmod(0o755)

                scratch_val = str(fx.root / 'tmp/custom-scratch') if scratch_override else ''
                env = {
                    **os.environ,
                    'PATH': f"{fx.root / 'mock-bin'}:/usr/bin:/bin",
                    'TEST_ROOT': str(fx.root),
                    'TEST_VERSION': '2.3.0',
                    'TEST_ARCH': 'amd64',
                    'TEST_BASE_DOMAIN': 'example.test',
                    'TEST_RELEASES_LIST_ERROR': 'hang_until_signal',
                    'MASTER_USER': 'AdminUser',
                    'MASTER_PASS': 'initial-master-secret-123',
                    'AF_PACKAGE_ACTION': 'install',
                    'AF_KEEP_EXISTING_SECRETS': '0',
                    'AF_APP_PORT': '8401',
                    'AF_JOB_SCRATCH_ROOT': scratch_val,
                    'TMPDIR': str(fx.root / 'tmp'),
                    'HOME': str(fx.root / 'home'),
                }
                (fx.root / '.af-test-env.json').write_text(
                    json.dumps({k: v for k, v in env.items() if k.startswith('TEST_')})
                )
                proc = subprocess.Popen(
                    ['/bin/bash', str(script_path)],
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                    start_new_session=True,
                )
                try:
                    marker = fx.root / '.af-api-curl-started'
                    deadline = _time.monotonic() + 15.0
                    while not marker.exists() and _time.monotonic() < deadline:
                        if proc.poll() is not None:
                            break
                        _time.sleep(0.05)
                    self.assertTrue(marker.exists(), f'curl did not start in time; rc={proc.poll()} stderr={proc.stderr.read() if proc.poll() is not None else ""}')
                    os.killpg(proc.pid, signal.SIGTERM)
                    proc.wait(timeout=15)
                finally:
                    if proc.poll() is None:
                        os.killpg(proc.pid, signal.SIGKILL)
                        proc.wait(timeout=5)
                    proc.stdout.close()
                    proc.stderr.close()

                self.assertNotEqual(proc.returncode, 0)
                self.assertEqual(list((fx.root / 'var/tmp').glob('gokapi-work-*')), [])
                self.assertEqual(list((fx.root / 'tmp').rglob('gokapi-api-err-*')), [])
                self.assertEqual(list((fx.root / 'tmp').rglob('gokapi-py-err-*')), [])
                self.assertEqual(list((fx.root / 'tmp').glob('tmp.*')), [])

    def test_inspection_wal_appearing_before_or_after_snapshot_counts_wal_only_user(self):
        # Round 10 #2: dropping pre-snapshot sidecar_sizes closes the race where a -wal appears
        # between the old lstat and before=snapshot(). Whether the -wal appears right before
        # snapshot() or during os.open() after snapshot(), the WAL-only user MUST be counted
        # (never falsely classified as zero_users).
        wal_writer = (
            "import os, sqlite3, sys\n"
            "c = sqlite3.connect(sys.argv[1])\n"
            "c.execute('PRAGMA journal_mode=WAL')\n"
            "c.execute('PRAGMA wal_autocheckpoint=0')\n"
            "c.execute(\"INSERT INTO Users (Name, Password, Permissions, Userlevel, LastOnline, ResetPassword) "
            "VALUES ('walonlyuser', 'walhash', 511, 0, 0, 0)\")\n"
            "c.commit()\n"
            "os._exit(0)\n"
        )

        for mode in ('after_snapshot_on_open', 'just_before_snapshot'):
            with self.subTest(mode=mode):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                self.assertEqual(fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
                db_file = fx.root / 'var/lib/gokapi/data/gokapi.sqlite'
                conn = sqlite3.connect(db_file)
                conn.execute('DELETE FROM Users')
                conn.commit()
                conn.execute('PRAGMA wal_checkpoint(TRUNCATE);')
                conn.close()
                for sfx in ('-wal', '-shm', '-journal'):
                    (fx.root / f'var/lib/gokapi/data/gokapi.sqlite{sfx}').unlink(missing_ok=True)
                self.assertEqual(fx.read_users(), [])

                fired_marker = fx.root / '.af-wal-race-fired'
                if mode == 'after_snapshot_on_open':
                    prelude = (
                        f'import os, subprocess, sys\n'
                        f'_real_open = os.open\n'
                        f'def _hook_open(path, flags, mode=0o777, *, dir_fd=None):\n'
                        f'    fd = _real_open(path, flags, mode, dir_fd=dir_fd)\n'
                        f'    if path == "gokapi.sqlite" and dir_fd is not None and not os.path.exists({str(fired_marker)!r}):\n'
                        f'        open({str(fired_marker)!r}, "w").close()\n'
                        f'        subprocess.run([{sys.executable!r}, "-I", "-c", {wal_writer!r}, {str(db_file)!r}], check=True)\n'
                        f'    return fd\n'
                        f'os.open = _hook_open\n'
                    )
                else:
                    prelude = (
                        f'import os, subprocess, sys\n'
                        f'_real_lstat = os.lstat\n'
                        f'def _hook_lstat(path, *, dir_fd=None):\n'
                        f'    if path == "gokapi.sqlite" and dir_fd is not None and not os.path.exists({str(fired_marker)!r}):\n'
                        f'        open({str(fired_marker)!r}, "w").close()\n'
                        f'        subprocess.run([{sys.executable!r}, "-I", "-c", {wal_writer!r}, {str(db_file)!r}], check=True)\n'
                        f'    return _real_lstat(path, dir_fd=dir_fd)\n'
                        f'os.lstat = _hook_lstat\n'
                    )
                self._install_python_hook(fx, 'def inspect_conn(', prelude)

                r = fx.run(
                    'update',
                    TEST_VERSION='2.2.4',
                    MASTER_USER='ShouldNotSeed',
                    MASTER_PASS='should-not-seed-123',
                )
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertTrue(fired_marker.exists(), 'WAL injection hook did not trigger')
                users = fx.read_users()
                self.assertEqual(len(users), 1, users)
                self.assertEqual(users[0][1], 'walonlyuser')
                self.assertNotIn('detected zero-user', (r.stdout + r.stderr).lower())
                self.assertNotIn('could not inspect', (r.stdout + r.stderr).lower())

    def test_scratch_root_symlink_target_with_dotdot_refused(self):
        # Lead r10 (audit L1, both models): a symlink whose target holds '..' after another symlink
        # would be validated lexically (normpath) but resolved differently by the kernel.
        fx = GokapiFixture()
        self.addCleanup(fx.close)
        base = fx.root / 'tmp/dd'
        (base / 'safe').mkdir(parents=True)
        (base / 'target').mkdir()
        openp = base / 'open'
        (openp / 'sub').mkdir(parents=True)
        (openp / 'target').mkdir()
        openp.chmod(0o777)
        self.addCleanup(openp.chmod, 0o755)
        for d in (base, base / 'safe', base / 'target', openp / 'sub', openp / 'target'):
            d.chmod(0o755)
        (base / 'safe' / 'sublink').symlink_to(openp / 'sub')
        (base / 'safe' / 'evil').symlink_to('sublink/../target')
        r = fx.run('install', TEST_VERSION='2.2.4', AF_JOB_SCRATCH_ROOT=str(base / 'safe' / 'evil' / 'scratch'))
        out = r.stdout + r.stderr
        self.assertNotEqual(r.returncode, 0, out)
        self.assertIn("has a '..' in its target", out)
        self.assertFalse((base / 'safe' / 'target' / 'scratch').exists())
        self.assertFalse((openp / 'target' / 'scratch').exists())
        self.assertFalse((fx.root / 'install/.gokapi.lock').exists())

    def test_sqlite_triggers_virtual_tables_refused_and_trusted_schema_off(self):
        # Round 10 #3/#4 + lead r10: PRAGMA trusted_schema=OFF on every root-opened connection.
        # A trigger, view or virtual table (also one hidden behind an SQL comment) is never read
        # before the stop: a plain update goes on uninspected, password rotation is refused before
        # any change, and the post-stop write path refuses it fatally. write_lock closes fd 9.
        installer_src = (ROOT / 'packages/package/install/installpackage-gokapi').read_text()
        self.assertGreaterEqual(installer_src.count('PRAGMA trusted_schema = OFF;'), 2)
        self.assertIn('write_lock "${PACKAGE_NAME}" 9>&-', installer_src)

        hidden_vtab = (
            "CREATE VIRTUAL TABLE evil_vtab USING fts5(content);",
            "PRAGMA writable_schema = ON;",
            "UPDATE sqlite_master SET sql = 'CREATE /* c */ VIRTUAL TABLE evil_vtab USING fts5(content)' "
            "WHERE name = 'evil_vtab';",
            "PRAGMA writable_schema = OFF;",
        )
        for kind, stmts in (
            ('trigger', ('CREATE TRIGGER evil_trig AFTER INSERT ON Users BEGIN SELECT 1; END;',)),
            ('view', ('CREATE VIEW evil_view AS SELECT * FROM Users;',)),
            ('virtual table', ('CREATE VIRTUAL TABLE evil_vtab USING fts5(content);',)),
            ('virtual table', hidden_vtab),
        ):
            with self.subTest(schema_object=kind, hidden=len(stmts) > 1):
                fx = GokapiFixture()
                self.addCleanup(fx.close)
                self.assertEqual(fx.run('install', TEST_VERSION='2.2.3').returncode, 0)
                db_file = fx.root / 'var/lib/gokapi/data/gokapi.sqlite'
                conn = sqlite3.connect(db_file)
                for stmt in stmts:
                    conn.execute(stmt)
                conn.commit()
                conn.close()

                cmd_before = len(fx.read_commands())
                r_rot = fx.run(
                    'update', TEST_VERSION='2.2.4', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='rotated-secret-456'
                )
                out_rot = (r_rot.stdout + r_rot.stderr).lower()
                self.assertEqual(r_rot.returncode, 1, out_rot)
                self.assertIn(kind, out_rot)
                self.assertIn('refusing gokapi password rotation', out_rot)
                new_cmds = fx.read_commands()[cmd_before:]
                # Only read-only probes may run before the refusal (no stop, chown, install, ...).
                self.assertLessEqual(len(new_cmds), 1, new_cmds)
                for c in new_cmds:
                    self.assertNotIn(c.get('cmd'), ('chown', 'install', 'useradd', 'usermod', 'curl'), new_cmds)
                    if c.get('cmd') == 'systemctl':
                        self.assertIn((c.get('args') or [''])[0], ('is-active', 'is-enabled', 'show', 'cat'), new_cmds)
                self.assertEqual((fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')

                r = fx.run('update', TEST_VERSION='2.2.4')
                out = (r.stdout + r.stderr).lower()
                self.assertEqual(r.returncode, 0, out)
                self.assertIn('not inspecting', out)
                self.assertIn(kind, out)
                self.assertEqual((fx.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.4')

        # Post-stop TOCTOU: trigger added during systemctl stop -> refused & rolled back
        fx_race = GokapiFixture()
        self.addCleanup(fx_race.close)
        self.assertEqual(fx_race.run('install', TEST_VERSION='2.2.3').returncode, 0)
        conn = sqlite3.connect(fx_race.root / 'var/lib/gokapi/data/gokapi.sqlite')
        conn.execute('DELETE FROM Users')
        conn.commit()
        conn.close()
        r_race = fx_race.run('update', TEST_VERSION='2.2.4', TEST_STOP_RACE_HOOK='add_trigger_during_stop')
        self.assertNotEqual(r_race.returncode, 0)
        self.assertIn('trigger', (r_race.stdout + r_race.stderr).lower())
        self.assertEqual((fx_race.root / 'opt/gokapi/.af-version').read_text().strip(), '2.2.3')
        self.assertEqual(fx_race.read_users(), [])

    def test_round8_inspect_dir_hardening_and_transient_vs_fatal_paths(self):
        # Round 10 #6: coverage for stale gokapi-ro-* sweep, remover deleting /var/lib/af-gokapi-inspect
        # (both DELETE_DATA values), non-0700 inspect dir refusal, copy cap exceeded -> transient,
        # snapshot change -> transient, FIFO -wal / hardlinked -journal -> fatal, vanished sidecar -> transient.

        # 1. Stale gokapi-ro-* sweep + remover deletes /var/lib/af-gokapi-inspect for both DELETE_DATA values
        self.assertEqual(self.fx.run('install', TEST_VERSION='2.2.4').returncode, 0)
        inspect_dir = self.fx.root / 'var/lib/af-gokapi-inspect'
        stale_dir = inspect_dir / 'gokapi-ro-stale123'
        stale_dir.mkdir(parents=True, mode=0o700)
        inspect_dir.chmod(0o700)
        (stale_dir / 'gokapi.sqlite').write_bytes(b'stale-copy')
        r_upd = self.fx.run('update', TEST_VERSION='2.2.4')
        self.assertEqual(r_upd.returncode, 0, r_upd.stdout + r_upd.stderr)
        self.assertFalse(stale_dir.exists(), 'stale gokapi-ro-* copy was not swept')

        for del_data in ('false', 'true'):
            with self.subTest(remover_delete_data=del_data):
                fx_rem = GokapiFixture()
                self.addCleanup(fx_rem.close)
                self.assertEqual(fx_rem.run('install', TEST_VERSION='2.2.4').returncode, 0)
                rem_inspect = fx_rem.root / 'var/lib/af-gokapi-inspect'
                (rem_inspect / 'gokapi-ro-orphan').mkdir(parents=True, mode=0o700)
                rem_inspect.chmod(0o700)
                r_rem = fx_rem.run('remove', DELETE_DATA=del_data)
                self.assertEqual(r_rem.returncode, 0, r_rem.stdout + r_rem.stderr)
                self.assertFalse(rem_inspect.exists(), f'remover failed to delete inspect dir (DELETE_DATA={del_data})')

        # 2. Non-0700 inspect dir refused (rc 1, no commands run)
        fx_mode = GokapiFixture()
        self.addCleanup(fx_mode.close)
        self.assertEqual(fx_mode.run('install', TEST_VERSION='2.2.4').returncode, 0)
        bad_inspect = fx_mode.root / 'var/lib/af-gokapi-inspect'
        bad_inspect.mkdir(parents=True, exist_ok=True)
        bad_inspect.chmod(0o755)
        cmd_before = len(fx_mode.read_commands())
        r_mode = fx_mode.run('update', TEST_VERSION='2.2.4')
        self.assertEqual(r_mode.returncode, 1)
        self.assertIn('mode 0700', r_mode.stdout + r_mode.stderr)
        self.assertEqual(len(fx_mode.read_commands()), cmd_before)

        # 3. Copy cap exceeded (>64 MiB sparse -wal) -> transient (exit path 3, rotation refused, no recovery)
        fx_cap = GokapiFixture()
        self.addCleanup(fx_cap.close)
        self.assertEqual(fx_cap.run('install', TEST_VERSION='2.2.4').returncode, 0)
        cap_db = fx_cap.root / 'var/lib/gokapi/data/gokapi.sqlite'
        c = sqlite3.connect(cap_db)
        c.execute('DELETE FROM Users')
        c.commit()
        c.execute('PRAGMA wal_checkpoint(TRUNCATE);')
        c.close()
        cap_wal = fx_cap.root / 'var/lib/gokapi/data/gokapi.sqlite-wal'
        with open(cap_wal, 'wb') as f:
            f.truncate(65 * 1024 * 1024)
        cmd_before = len(fx_cap.read_commands())
        r_cap_rot = fx_cap.run(
            'reinstall', TEST_VERSION='2.2.4', AF_KEEP_EXISTING_SECRETS='0', AF_CONFIG_PASS='rotate-cap-123'
        )
        out_cap_rot = (r_cap_rot.stdout + r_cap_rot.stderr).lower()
        self.assertNotEqual(r_cap_rot.returncode, 0)
        self.assertIn('could not be inspected', out_cap_rot)
        self.assertIn('copy limit', out_cap_rot)
        self.assertNotIn('while gokapi was running', out_cap_rot)
        self.assertFalse(any(cmd['cmd'] in ('apt-get', 'systemctl', 'chown') for cmd in fx_cap.read_commands()[cmd_before:]))

        r_cap_plain = fx_cap.run('update', TEST_VERSION='2.2.4', MASTER_USER='CapAdmin', MASTER_PASS='cap-secret-123')
        out_cap_plain = (r_cap_plain.stdout + r_cap_plain.stderr).lower()
        self.assertEqual(r_cap_plain.returncode, 0, r_cap_plain.stdout + r_cap_plain.stderr)
        self.assertIn('could not inspect', out_cap_plain)
        self.assertIn('copy limit', out_cap_plain)
        self.assertEqual(fx_cap.read_users(), [], 'zero-user recovery must be skipped when copy cap exceeded')

        # 4. Snapshot change mid-copy -> transient (plain update warns & skips recovery; rotation refused)
        fx_snap = GokapiFixture()
        self.addCleanup(fx_snap.close)
        self.assertEqual(fx_snap.run('install', TEST_VERSION='2.2.4').returncode, 0)
        snap_db = fx_snap.root / 'var/lib/gokapi/data/gokapi.sqlite'
        c = sqlite3.connect(snap_db)
        c.execute('DELETE FROM Users')
        c.commit()
        c.execute('PRAGMA wal_checkpoint(TRUNCATE);')
        c.close()
        self._install_python_hook(
            fx_snap,
            'def inspect_conn(',
            f'import os\n'
            f'_real_read = os.read\n'
            f'_bumped = False\n'
            f'def _hook_read(fd, n):\n'
            f'    global _bumped\n'
            f'    data = _real_read(fd, n)\n'
            f'    if not _bumped:\n'
            f'        _bumped = True\n'
            f'        st = os.stat({str(snap_db)!r})\n'
            f'        os.utime({str(snap_db)!r}, ns=(st.st_atime_ns, st.st_mtime_ns + 1_000_000_000))\n'
            f'    return data\n'
            f'os.read = _hook_read\n',
        )
        r_snap = fx_snap.run('update', TEST_VERSION='2.2.4', MASTER_USER='SnapAdmin', MASTER_PASS='snap-secret-123')
        out_snap = (r_snap.stdout + r_snap.stderr).lower()
        self.assertEqual(r_snap.returncode, 0, r_snap.stdout + r_snap.stderr)
        self.assertIn('could not inspect', out_snap)
        self.assertIn('changed during inspection', out_snap)
        self.assertEqual(fx_snap.read_users(), [])

        # 5. FIFO -wal and hardlinked -journal -> fatal (rc 1, no transient warning), both pre-existing
        #    and when swapped in right before snapshot() inside gokapi_inspect_sqlite_once.
        for kind, inject_at_inspect in (
            ('fifo_wal', False),
            ('fifo_wal', True),
            ('hardlink_journal', False),
            ('hardlink_journal', True),
        ):
            with self.subTest(fatal_sidecar=kind, inject_at_inspect=inject_at_inspect):
                fx_fat = GokapiFixture()
                self.addCleanup(fx_fat.close)
                self.assertEqual(fx_fat.run('install', TEST_VERSION='2.2.4').returncode, 0)
                data_dir = fx_fat.root / 'var/lib/gokapi/data'
                wal_p = data_dir / 'gokapi.sqlite-wal'
                jrn_p = data_dir / 'gokapi.sqlite-journal'
                outside = fx_fat.root / 'tmp/hardlink-peer'
                outside.write_bytes(b'peer')
                wal_p.unlink(missing_ok=True)
                jrn_p.unlink(missing_ok=True)
                if not inject_at_inspect:
                    if kind == 'fifo_wal':
                        os.mkfifo(wal_p)
                    else:
                        os.link(outside, jrn_p)
                else:
                    if kind == 'fifo_wal':
                        inject_stmt = f'os.mkfifo({str(wal_p)!r})'
                    else:
                        inject_stmt = f'os.link({str(outside)!r}, {str(jrn_p)!r})'
                    self._install_python_hook(
                        fx_fat,
                        'def inspect_conn(',
                        f'import os\n'
                        f'_real_lstat = os.lstat\n'
                        f'_done = False\n'
                        f'def _hook_lstat(path, *, dir_fd=None):\n'
                        f'    global _done\n'
                        f'    if not _done and path == "gokapi.sqlite" and dir_fd is not None:\n'
                        f'        _done = True\n'
                        f'        {inject_stmt}\n'
                        f'    return _real_lstat(path, dir_fd=dir_fd)\n'
                        f'os.lstat = _hook_lstat\n',
                    )
                cmd_before = len(fx_fat.read_commands())
                r_fat = fx_fat.run('update', TEST_VERSION='2.2.4')
                out_fat = (r_fat.stdout + r_fat.stderr).lower()
                self.assertEqual(r_fat.returncode, 1, r_fat.stdout + r_fat.stderr)
                self.assertNotIn('could not inspect', out_fat)
                if inject_at_inspect:
                    self.assertIn('refusing unsafe sqlite file', out_fat)
                self.assertEqual(len(fx_fat.read_commands()), cmd_before)

        # 6. Vanished sidecar between before=snapshot() and os.open() -> transient
        fx_van = GokapiFixture()
        self.addCleanup(fx_van.close)
        self.assertEqual(fx_van.run('install', TEST_VERSION='2.2.4').returncode, 0)
        van_db = fx_van.root / 'var/lib/gokapi/data/gokapi.sqlite'
        c = sqlite3.connect(van_db)
        c.execute('DELETE FROM Users')
        c.commit()
        c.execute('PRAGMA wal_checkpoint(TRUNCATE);')
        c.close()
        van_wal = fx_van.root / 'var/lib/gokapi/data/gokapi.sqlite-wal'
        van_wal.write_bytes(b'non-empty-wal-placeholder')
        self._install_python_hook(
            fx_van,
            'def inspect_conn(',
            f'import os\n'
            f'_real_lstat = os.lstat\n'
            f'_real_open = os.open\n'
            f'def _hook_lstat(path, *, dir_fd=None):\n'
            f'    if path == "gokapi.sqlite-wal" and dir_fd is not None and not os.path.exists({str(van_wal)!r}):\n'
            f'        with open({str(van_wal)!r}, "wb") as f:\n'
            f'            f.write(b"non-empty-wal-placeholder")\n'
            f'    return _real_lstat(path, dir_fd=dir_fd)\n'
            f'def _hook_open(path, flags, mode=0o777, *, dir_fd=None):\n'
            f'    if path == "gokapi.sqlite-wal" and dir_fd is not None:\n'
            f'        os.unlink({str(van_wal)!r})\n'
            f'    return _real_open(path, flags, mode, dir_fd=dir_fd)\n'
            f'os.lstat = _hook_lstat\n'
            f'os.open = _hook_open\n',
        )
        r_van = fx_van.run('update', TEST_VERSION='2.2.4', MASTER_USER='VanAdmin', MASTER_PASS='van-secret-123')
        out_van = (r_van.stdout + r_van.stderr).lower()
        self.assertEqual(r_van.returncode, 0, r_van.stdout + r_van.stderr)
        self.assertIn('could not inspect', out_van)
        self.assertIn('vanished during inspection', out_van)
        self.assertEqual(fx_van.read_users(), [])


class GokapiCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "gokapi")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == '__main__':
    unittest.main()
