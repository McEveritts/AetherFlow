import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import ROOT, common_functions, read_common_sh_source, replace_paths_once


FAKE_COMMAND = '''#!/usr/bin/python3
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

root = Path(os.environ['TEST_ROOT'])
program = Path(sys.argv[0]).name
arguments = sys.argv[1:]
with (root / 'commands').open('a') as output:
    output.write(program + ' ' + ' '.join(arguments) + '\\n')
operation = arguments[0] if program == 'systemctl' and arguments else program
if program == 'apt-get' and 'autoremove' in arguments:
    operation = 'autoremove'
if program == 'systemctl' and 'rtorrent.service' in arguments:
    unit = root / 'etc/systemd/system/rtorrent.service'
    group = root / 'sys/fs/cgroup/system.slice/rtorrent.service'
    if operation == 'show':
        load_state = 'loaded' if unit.is_file() else 'not-found'
        if '--property=KillMode' in arguments:
            unit_lines = unit.read_text().splitlines() if unit.is_file() else []
            stop_hook = next((line for line in unit_lines if line.startswith('ExecStop=')), 'ExecStop=')
            if os.environ.get('CUSTOM_STOP_HOOK') == '1':
                stop_hook = 'ExecStop=/fixture/custom-stop'
            print('LoadState=' + load_state + '\\nKillMode=control-group')
            if stop_hook != 'ExecStop=':
                print(stop_hook)
            if os.environ.get('CUSTOM_STOP_POST_HOOK') == '1':
                print('ExecStopPost=/fixture/custom-stop-post')
        elif '--property=ControlGroup' in arguments:
            print('/system.slice/rtorrent.service' if unit.is_file() else '')
        else:
            print('LoadState=' + load_state + '\\nActiveState=inactive\\nMainPID=0\\nUnitFileState=disabled')
        sys.exit(0)
    if operation == 'stop':
        if not unit.is_file():
            sys.exit(5)
        if 'killall' in unit.read_text():
            raise RuntimeError('host-wide legacy stop hook was still installed')
        if os.environ.get('MANAGED_PROCESS_STAYS') != '1':
            (group / 'cgroup.events').write_text('populated 0\\n')
        sys.exit(0)
if operation == 'show':
    print(os.environ.get('UNIT_STATE', ''))
    sys.exit(int(os.environ.get('STATE_EXIT', '1')))
if operation == os.environ.get('FAIL_OPERATION') and (not os.environ.get('FAIL_UNIT') or os.environ['FAIL_UNIT'] in arguments):
    sys.exit(1)
if program == 'su' and os.environ.get('FAIL_SQL') and os.environ['FAIL_SQL'] in ' '.join(arguments):
    sys.exit(42)
if program == 'getent':
    sys.exit(int(os.environ.get('ACCOUNT_EXIT', '0')))
if program == 'pgrep':
    sys.exit(int(os.environ.get('PROCESS_EXIT', '1')))
if program in ('runuser', 'mysql'):
    sql = sys.stdin.read()
    with (root / 'sql').open('a') as output:
        output.write(sql)
    if program == 'runuser' and 'SELECT (SELECT count(*) FROM pg_database' in sql:
        print(os.environ.get('REMAINING_PG_OBJECTS', '0'))
if program == 'rm':
    for argument in arguments:
        if not argument.startswith('-') and not argument.startswith(str(root) + '/'):
            raise RuntimeError('refusing non-fixture removal: ' + argument)
    if os.environ.get('FAIL_PATH') in arguments:
        sys.exit(1)
    sys.exit(subprocess.run(['/bin/rm', *arguments]).returncode)
'''


class MarketplaceTeardownTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.bin = self.root / 'fake-bin'
        self.bin.mkdir()
        for command in ('systemctl', 'apt-get', 'userdel', 'groupdel', 'getent', 'id', 'runuser', 'rm', 'killall', 'pgrep', 'a2dissite', 'apache2ctl', 'mysql', 'su'):
            path = self.bin / command
            path.write_text(FAKE_COMMAND)
            path.chmod(0o755)
        self.file('install/.syncthing.lock', 'installed')
        self.file('etc/systemd/system/syncthing.service', 'unit')
        self.file('var/lib/syncthing/config.xml', 'configuration')

    def file(self, relative, content):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        return path

    def rebase(self, source):
        import re
        rebased = replace_paths_once(source, [(prefix, str(self.root) + prefix) for prefix in
                                              ('/etc/', '/var/', '/opt/', '/home/', '/install/', '/usr/local/', '/usr/bin/', '/usr/sbin/', '/usr/share/', '/usr/lib/', '/usr/libexec/', '/run/', '/srv/', '/mnt/', '/sys/')])
        return re.sub(r'(?<![A-Za-z0-9_./-])/data(?=[/"\'\s]|$)', str(self.root) + '/data', rebased)

    def run_remove(self, package='syncthing', **environment):
        names = ('purge_systemd_unit', 'purge_system_user', 'remove_apache_app_listener', 'command_exists', 'purge_app_archive_backups', 'safe_rm_rf', 'validate_config_paths', 'safe_config_python', 'read_app_database_config', 'nextcloud_database_ownership')
        source = read_common_sh_source()
        names += tuple(name for name in ('systemd_unit_inactive', 'stop_systemd_unit', 'purge_systemd_units', 'prepare_rtorrent_scoped_stop')
                       if f'\n{name}() ' in source)
        helpers = self.rebase(common_functions(*names))
        common = '''set -euo pipefail
require_root() { :; }
log_info() { printf '%s\\n' "$*"; }
print_info() { printf '%s\\n' "$*"; }
print_error() { printf '%s\\n' "$*" >&2; }
report_progress() { printf '[PROGRESS:%s] %s\\n' "$1" "$2"; }
remove_lock() { rm -f "$TEST_ROOT/install/.$1.lock"; }
'''
        self.file('packages/common.sh', common + helpers)
        self.file('packages/youtube-common.sh', self.rebase((ROOT / 'packages/youtube-common.sh').read_text()))
        script = self.file(f'packages/package/remove/removepackage-{package}', self.rebase(
            (ROOT / f'packages/package/remove/removepackage-{package}').read_text()))
        return subprocess.run(['bash', str(script)], env={
            **os.environ, 'PATH': f'{self.bin}:{os.environ["PATH"]}', 'TEST_ROOT': str(self.root),
            **environment,
        }, capture_output=True, text=True, timeout=15)


    def test_failed_stop_blocks_ordinary_remove_and_explicit_purge(self):
        for purge in ('false', 'true'):
            with self.subTest(purge=purge):
                result = self.run_remove(DELETE_DATA=purge, FAIL_OPERATION='stop')
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                for path in ('install/.syncthing.lock', 'etc/systemd/system/syncthing.service',
                             'var/lib/syncthing/config.xml'):
                    self.assertTrue((self.root / path).is_file(), path)
                commands = (self.root / 'commands').read_text()
                self.assertNotIn('apt-get ', commands)
                self.assertNotIn('userdel ', commands)
                self.assertNotIn('PROGRESS:100', result.stdout)


    def test_purge_refuses_mounted_service_home(self):
        home = self.file('home/syncthing/operator-data', 'retained')
        mountpoint = self.bin / 'mountpoint'
        mountpoint.write_text('#!/bin/bash\n[[ "${@: -1}" == "$TEST_ROOT/home/syncthing" ]]\n')
        mountpoint.chmod(0o755)
        result = self.run_remove(DELETE_DATA='true')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Refusing recursive removal of a mount point', result.stderr)
        self.assertEqual(home.read_text(), 'retained')
        self.assertTrue((self.root / 'install/.syncthing.lock').exists())
        self.assertTrue((self.root / 'install/.syncthing.lock').is_file())


    def seed_rtorrent(self):
        self.file('etc/systemd/system/rtorrent.service', self.rebase(
            '[Unit]\nDescription=Retained description\n[Service]\nExecStop=/usr/bin/killall -w -s 2 /usr/bin/rtorrent\n'))
        self.file('install/.rtorrent.lock', 'installed')
        self.file('var/lib/rtorrent/sentinel', 'managed data')
        managed = self.file('sys/fs/cgroup/system.slice/rtorrent.service/cgroup.events', 'populated 1\n')
        independent = self.file('sys/fs/cgroup/system.slice/independent-rtorrent.service/cgroup.events', 'populated 1\n')
        self.file('commands', '')
        return managed, independent


    def test_rtorrent_refuses_teardown_if_managed_cgroup_is_populated_or_stop_is_unscoped(self):
        for blocker in ('MANAGED_PROCESS_STAYS', 'CUSTOM_STOP_HOOK', 'CUSTOM_STOP_POST_HOOK'):
            with self.subTest(blocker=blocker):
                managed, independent = self.seed_rtorrent()
                result = self.run_remove('rtorrent', DELETE_DATA='true', **{blocker: '1'})
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(managed.read_text(), 'populated 1\n')
                self.assertEqual(independent.read_text(), 'populated 1\n')
                self.assertTrue((self.root / 'install/.rtorrent.lock').is_file())
                self.assertTrue((self.root / 'var/lib/rtorrent/sentinel').is_file())
                self.assertIn('Description=Retained description', (self.root / 'etc/systemd/system/rtorrent.service').read_text())
                commands = (self.root / 'commands').read_text()
                self.assertNotIn('apt-get ', commands)
                if blocker.startswith('CUSTOM_STOP_'):
                    self.assertNotIn('systemctl stop ', commands)


    def test_final_marker_unlink_failure_is_not_success(self):
        result = self.run_remove(FAIL_PATH=str(self.root / 'install/.syncthing.lock'))
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue((self.root / 'install/.syncthing.lock').is_file())
        self.assertNotIn('PROGRESS:100', result.stdout)


    def prepare_shared_web_app(self, package):
        self.file(f'install/.{package}.lock', 'installed')
        self.file(f'var/www/{package}/sentinel', 'application data')
        self.file(f'etc/apache2/sites-available/{package}.conf', 'VirtualHost')
        self.file(f'etc/apache2/sites-enabled/{package}.conf', 'VirtualHost')
        if package == 'nextcloud':
            self.file('var/lib/nextcloud/sentinel', 'database-dependent data')
            data_dir = f'{self.root}/var/lib/nextcloud/data'
            self.file('var/lib/nextcloud/data/.af-purge-check', 'sentinel')
            config_file = self.file(
                'var/www/nextcloud/config/config.php',
                "<?php\n$CONFIG = [\n"
                "  'dbtype' => 'mysql',\n"
                "  'dbname' => 'nextcloud',\n"
                "  'dbhost' => 'localhost',\n"
                "  'dbuser' => 'nextclouduser',\n"
                "  'dbpassword' => 'secret',\n"
                f"  'datadirectory' => '{data_dir}',\n"
                "];\n",
            )
            config_file.chmod(0o640)
            ownership_payload = {
                'format': 1,
                'application': 'nextcloud',
                'backend': 'mysql',
                'database': 'nextcloud',
                'host': 'localhost',
                'username': 'nextclouduser',
                'password_sha256': hashlib.sha256(b'secret').hexdigest(),
                'data_directory': data_dir,
            }
            owner_file = self.file('opt/AetherFlow/logs/nextcloud_database_owner.json', json.dumps(ownership_payload, sort_keys=True) + '\n')
            owner_file.parent.chmod(0o755)
            owner_file.chmod(0o600)
            self.file('opt/AetherFlow/logs/nextcloud_credentials.txt', 'credentials')


    def test_common_sh_retained_receipt_lifecycle_and_symlink_safety(self):
        install_dir = self.root / 'install'
        install_dir.mkdir(parents=True, exist_ok=True)
        common_sh = ROOT / 'packages/common.sh'

        def run_common(snippet: str, extra_env=None):
            env = {
                'PATH': '/usr/bin:/bin',
                'LOCK_DIR': str(install_dir),
                'LOGFILE': str(self.root / 'install.log'),
                'AETHERFLOW_FS_ROOT': str(self.root),
                'AETHERFLOW_SKIP_ENV_FILES': '1',
            }
            if extra_env:
                env.update(extra_env)
            return subprocess.run(
                [
                    'bash',
                    '-c',
                    f'set -euo pipefail\nsource "{common_sh}"\npurge_app_backups() {{ :; }}\n{snippet}',
                ],
                env=env,
                capture_output=True,
                text=True,
            )

        # 1. Retained remove writes .rclone.retained when .rclone.lock existed, and clears .rclone.lock
        (install_dir / '.rclone.lock').write_text('installed\n')
        res = run_common('DELETE_DATA=false remove_lock rclone')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse((install_dir / '.rclone.lock').exists())
        retained_file = install_dir / '.rclone.retained'
        self.assertTrue(retained_file.is_file())
        retained_text = retained_file.read_text()
        self.assertIn('package=rclone\n', retained_text)
        self.assertIn('state=retained\n', retained_text)

        # 2. Explicit purge clears .rclone.retained
        res = run_common('DELETE_DATA=true remove_lock rclone')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse(retained_file.exists())

        # 3. Retained remove on a never-managed package (no lock) does NOT create a spurious .retained
        res = run_common('DELETE_DATA=false remove_lock nevermanaged')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertFalse((install_dir / '.nevermanaged.retained').exists())

        # 4. write_lock clears any prior .retained receipt
        retained_file.write_text('package=rclone\nstate=retained\n')
        res = run_common('write_lock rclone')
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((install_dir / '.rclone.lock').is_file())
        self.assertFalse(retained_file.exists())

        # 5. Symlinked .retained receipt is refused fail-closed
        outside = self.root / 'outside-retained'
        outside.write_text('package=rclone\nstate=retained\n')
        retained_file.symlink_to(outside)
        res = run_common('DELETE_DATA=true remove_lock rclone')
        self.assertNotEqual(res.returncode, 0)
        self.assertIn('Refusing unsafe retained installation receipt path', res.stderr)


if __name__ == '__main__':
    unittest.main()
