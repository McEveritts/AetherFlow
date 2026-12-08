#!/usr/bin/env python3
"""Exercise Marketplace scripts with real files and mocked host commands."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest
import zipfile
import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions, mock_rutorrent_backend, read_common_sh_source

ROOT = Path(__file__).resolve().parents[1]
MOCK = r'''#!/usr/bin/python3
import hashlib, os, pathlib, shutil, subprocess, sys
root = pathlib.Path(os.environ['TEST_ROOT'])
command, args = pathlib.Path(sys.argv[0]).name, sys.argv[1:]
with (root / 'commands').open('a') as log:
    log.write(command + ' ' + ' '.join(args) + '\n')
if command == 'dpkg':
    if '--compare-versions' in args:
        if os.path.exists('/usr/bin/dpkg'):
            sys.exit(subprocess.run(['/usr/bin/dpkg', *args]).returncode)
        sys.path.insert(0, '__AF_TESTS_DIR__')
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(args))
    print('amd64')
elif command == 'dpkg-deb':
    print('2.1.0')
elif command == 'dpkg-query':
    print('installed 2.1.0' if any('db:Status-Status' in argument for argument in args) else '2.1.0')
elif command == 'curl':
    if '-o' not in args:
        print('{}')
        sys.exit(0)
    target = pathlib.Path(args[args.index('-o') + 1])
    if os.environ.get('FAIL_STAGE') == 'download':
        sys.exit(22)
    if any('nextcloud' in arg for arg in args):
        shutil.copyfile(root / 'nextcloud.zip', target)
    elif os.environ.get('FAIL_STAGE') == 'invalid-binary':
        target.write_text('not a binary')
    else:
        shutil.copyfile('/bin/true', target)
    pathlib.Path(str(target) + '.sha256').write_text(hashlib.sha256(target.read_bytes()).hexdigest() + '\n')
elif command == 'git':
    if args[0] == 'ls-remote' and any(repo in arg for arg in args for repo in ('ruTorrent', 'Organizr', 'uptime-kuma')):
        print('abcdef123456\trefs/tags/v2.1.0')
    elif 'rev-parse' in args and any(tok in arg for arg in args for tok in ('.rutorrent-build.', '.organizr-build.', '.uptime-kuma-build.')):
        print('abcdef123456')
    elif args[0] == 'clone':
        target = pathlib.Path(args[-1])
        target.mkdir(parents=True, exist_ok=True)
        (target / 'new-code').write_text('new-code')
        if any('ruTorrent' in arg for arg in args):
            (target / 'conf').mkdir()
            (target / 'conf/config.php').write_text('<?php $scgi_port = 15000;')
        elif any('Organizr' in arg for arg in args):
            (target / 'api/config').mkdir(parents=True)
            (target / 'api/config/default.php').write_text('2.1.0')
    else:
        print('v2.1.0')
elif command == 'npm':
    if os.environ.get('FAIL_STAGE') == 'build':
        sys.exit(1)
elif command == 'mysql':
    if '-Nse' in args:
        if os.environ.get('TEST_DB_EXISTS') == '1':
            print('nextcloud')
    else:
        with (root / 'sql').open('a') as output:
            output.write(sys.stdin.read())
elif command == 'sudo':
    if 'create' in args and '--random-password' in args and (root / 'var/lib/gitea/data/gitea.db').exists():
        sys.exit(1)
    if 'upgrade' in args and os.environ.get('FAIL_STAGE') == 'upgrade':
        sys.exit(1)
elif command == 'systemctl':
    units = [argument.removesuffix('.service') for argument in args[1:] if not argument.startswith('-')]
    if args[0] == 'is-active':
        sys.exit(0 if all((root / ('active-' + unit)).exists() for unit in units) else 3)
    if args[0] in ('start', 'restart') or args[0] == 'enable' and '--now' in args:
        for unit in units:
            (root / ('active-' + unit)).touch()
    if args[0] == 'stop':
        (root / 'stopped').touch()
        for unit in units:
            (root / ('active-' + unit)).unlink(missing_ok=True)
elif command == 'apache2ctl':
    if os.environ.get('FAIL_STAGE') == 'apache-config':
        sys.exit(1)
elif command == 'openssl':
    print('test-database-password')
elif command == 'mysqldump':
    print('-- fixture database backup')
elif command == 'htpasswd':
    print(f"{args[-1]}:$2y$05$fixturehash")
elif command in ('apt-get', 'id', 'chown', 'a2enmod', 'a2ensite', 'a2dissite', 'apache2ctl', 'useradd', 'userdel', 'groupdel', 'getent', 'su', 'install'):
    pass
else:
    raise RuntimeError((command, args))
'''


class MarketplaceLifecycleTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for directory in ('mock-bin', 'opt/AetherFlow/packages', 'opt/AetherFlow/logs',
                          'var/log/aetherflow', 'var/www', 'etc/systemd/system',
                          'etc/apache2/sites-available', 'usr/local/bin', 'usr/bin', 'usr/sbin', 'usr/lib', 'usr/share', 'srv', 'install'):
            (self.root / directory).mkdir(parents=True)
        for command in ('dpkg', 'dpkg-deb', 'dpkg-query', 'curl', 'git', 'npm', 'mysql', 'sudo', 'systemctl',
                        'openssl', 'apt-get', 'id', 'chown', 'a2enmod', 'a2ensite', 'a2dissite', 'apache2ctl', 'useradd', 'userdel', 'groupdel', 'getent', 'su', 'mysqldump', 'htpasswd'):
            path = self.root / 'mock-bin' / command
            path.write_text(MOCK.replace('__AF_TESTS_DIR__', str(ROOT / 'tests')))
            path.chmod(0o755)
            shutil.copy2(path, self.root / 'usr/bin' / command)
        source = read_common_sh_source()
        helpers = source[source.index('command_exists()'):source.index('lock_path()')]
        helpers += common_functions('systemd_unit_inactive', 'stop_systemd_unit', 'verify_systemd_service_active',
                                    'wait_for_service_ready', 'af_write_failure_receipt',
                                    'af_extract_zip_archive')
        helpers = self.rebase(helpers)
        user_helper = source[source.index('purge_system_user()'):source.index('load_master_credentials()')]
        user_helper = user_helper.replace('/home/', str(self.root) + '/home/')
        common = '''set -euo pipefail
MASTER_USER=test-admin
MASTER_PASS=test-password
load_master_credentials() { :; }
log_info() { printf '%s\\n' "$*" >> "$LOGFILE"; }
log_warn() { printf '%s\\n' "$*" >> "$LOGFILE"; }
print_error() { printf '%s\\n' "$*" >&2; }
print_warn() { printf '%s\\n' "$*" >&2; }
report_progress() { :; }
require_root() { :; }
ensure_node() { :; }
github_latest_tag() { printf '2.1.0\\n'; }
get_base_domain() { :; }
write_lock() { touch "$TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; [[ -z "${AF_ARCHIVE_BACKUP:-}" ]] || rm -f "$AF_ARCHIVE_BACKUP/.af-archive-pending"; }
lock_path() { printf '%s/install/.%s.lock\\n' "$TEST_ROOT" "$1"; }
remove_lock() { rm -f "$TEST_ROOT/install/.$1.lock"; }
purge_systemd_unit() { :; }
'''
        self.common = self.root / 'opt/AetherFlow/packages/common.sh'
        self.common.write_text(common + helpers + user_helper)
        with zipfile.ZipFile(self.root / 'nextcloud.zip', 'w') as archive:
            archive.writestr('nextcloud/occ', 'new-code')
            archive.writestr('nextcloud/version.php', "<?php $OC_VersionString = '32.0.1';")
            archive.writestr('nextcloud/config/sample.php', 'new-default')

    def file(self, relative, content):
        target = self.root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content)
        return target

    def rebase(self, source):
        prefixes = ('/opt', '/var', '/etc', '/usr/local', '/usr/bin', '/usr/sbin', '/usr/lib', '/usr/share', '/srv', '/mnt', '/run', '/root', '/install', '/data', '/tmp', '/home')
        pattern = re.compile(r'(?<![\w/.-])(' + '|'.join(re.escape(prefix) for prefix in prefixes) + r')(?=/|[^\w.-]|$)')
        return pattern.sub(lambda match: str(self.root) + match.group(0), source)

    def mark_dispatcharr_data_owned(self):
        marker = self.file('var/lib/dispatcharr/.aetherflow-data-owner', f'aetherflow-dispatcharr-data-v1:{self.root}/var/lib/dispatcharr\n')
        marker.chmod(0o600)
        marker.parent.chmod(0o755)

    def run_script(self, package, action='install', **environment):
        if package == 'rutorrent' and action == 'install':
            mock_rutorrent_backend(self.root / 'mock-bin')
        source = (ROOT / f'packages/package/{action}/{action}package-{package}').read_text()
        (self.root / 'tmp').mkdir(exist_ok=True)
        source = self.rebase(source)
        script = self.root / 'script'
        script.write_text(source)
        return subprocess.run(['bash', str(script)], env={
            **os.environ, 'PATH': f"{self.root}/mock-bin:{os.environ['PATH']}",
            'TEST_ROOT': str(self.root), 'AETHERFLOW_INSTALL_ROOT': str(self.root),
            'TMPDIR': str(self.root / 'tmp'),
            'AETHERFLOW_APACHE_ROOT': str(self.root / 'etc/apache2'), 'AF_PACKAGE_ACTION': 'update', **environment,
        }, text=True, capture_output=True, timeout=30)

    def assert_success(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


    def test_atomic_binary_replacement_while_old_inode_is_running(self):
        binary = self.root / 'sleep'
        shutil.copyfile('/bin/sleep', binary)
        binary.chmod(0o755)
        process = subprocess.Popen([str(binary), '30'])
        self.addCleanup(lambda: process.wait(timeout=5))
        self.addCleanup(process.terminate)
        old_inode = binary.stat().st_ino
        replacement = self.root / 'replacement'
        shutil.copyfile('/bin/true', replacement)
        result = subprocess.run(['bash', '-c', 'source "$1"; install_binary_atomic "$2" "$3"',
                                 'test', str(self.common), str(replacement), str(binary)],
                                env={**os.environ, 'LOGFILE': str(self.root / 'log')}, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotEqual(binary.stat().st_ino, old_inode)
        self.assertIsNone(process.poll())


    def test_port_configuration_preserves_other_settings(self):
        cases = [
            ('yaml', 'port', 'general', 'general:\n  port: 6767\n  password: keep\nother:\n  port: 1234\n'),
            ('ini', 'port', 'server', '[server]\nport = 7474\nsecret = keep\n[other]\nport = 1234\n'),
            ('xml', 'Port', 'Config', '<Config><Port>8989</Port><ApiKey>keep</ApiKey></Config>'),
            ('json', 'main.port', '', '{"main":{"port":5055,"apiKey":"keep"},"other":1234}'),
        ]
        for kind, key, section, content in cases:
            with self.subTest(kind=kind):
                config = self.file('config', content)
                result = subprocess.run([
                    'bash', '-c', 'source "$1"; set_config_value "$2" "$3" "$4" "$5" "$6"',
                    'test', str(self.common), str(config), kind, key, '17800', section,
                ], env={**os.environ, 'LOGFILE': str(self.root / 'log')}, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                updated = config.read_text()
                self.assertIn('17800', updated)
                self.assertIn('keep', updated)
                if kind != 'xml':
                    self.assertIn('1234', updated)


if __name__ == '__main__':
    unittest.main()
