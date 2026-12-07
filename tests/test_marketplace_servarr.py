"""Real archive entry points with synthetic releases and isolated host commands."""
import errno
import gzip
import io
import json
import os
from pathlib import Path
import re
import shutil
import socket
import hashlib
import subprocess
import tarfile
import tempfile
import unittest

import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions, read_common_sh_source, replace_paths_once

ROOT = Path(__file__).resolve().parents[1]
APPLICATIONS = {
    'sonarr': ('Sonarr', 'v3'),
    'radarr': ('Radarr', 'v3'),
    'lidarr': ('Lidarr', 'v1'),
    'readarr': ('Readarr', 'v1'),
    'prowlarr': ('Prowlarr', 'v1'),
    'ombi': ('Ombi', None),
    'jackett': ('Jackett', None),
    'adguardhome': ('AdGuardHome', None),
    'navidrome': ('navidrome', None),
    'librespeed': ('librespeed', None),
}
EXECUTABLES = {'jackett': 'jackett', 'librespeed': 'speedtest-backend'}
FLAT_ARCHIVES = {'ombi', 'navidrome', 'librespeed'}
HOST_COMMAND = r'''#!/usr/bin/python3
import json, os, pathlib, shutil, subprocess, sys
root = pathlib.Path(os.environ['TEST_ROOT'])
command, arguments = pathlib.Path(sys.argv[0]).name, sys.argv[1:]
with (root / 'commands.jsonl').open('a') as output:
    output.write(json.dumps([command, *arguments]) + '\n')
failure = os.environ.get('FAIL_STAGE', '')
if command == 'dpkg':
    if '--compare-versions' in arguments:
        if os.path.exists('/usr/bin/dpkg'):
            sys.exit(subprocess.run(['/usr/bin/dpkg', *arguments]).returncode)
        sys.path.insert(0, '__AF_TESTS_DIR__')
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(arguments))
    print(os.environ.get('TEST_ARCH', 'amd64'))
elif command == 'curl':
    if '-o' in arguments:
        if failure == 'download': sys.exit(22)
        target = pathlib.Path(arguments[arguments.index('-o') + 1])
        if failure == 'archive': target.write_text('not a tarball')
        else: shutil.copyfile(root / 'release.tar.gz', target)
    elif failure == 'readiness':
        sys.exit(22)
    else:
        print('{"status":"OK"}')
elif command == 'systemctl':
    active = root / ('active-' + os.environ['TEST_APP'])
    if arguments[0] == 'show':
        print('LoadState=loaded\nActiveState=' + ('active' if active.exists() else 'inactive'))
    if arguments[0] == 'is-active': sys.exit(0 if active.exists() else 3)
    if arguments[0] == 'stop':
        if failure == 'stop': sys.exit(73)
        active.unlink(missing_ok=True)
    executable = pathlib.Path(os.environ['TEST_EXECUTABLE_PATH'])
    if arguments[0] in ('enable', 'restart') and failure in ('activation', 'signal') and executable.exists() and 'fixture executable' in executable.read_text():
        database = pathlib.Path(os.environ['TEST_DATABASE'])
        database.write_text('simulated incomplete migration')
        if failure == 'signal':
            import signal
            os.kill(os.getppid(), signal.SIGTERM)
        sys.exit(73)
    if arguments[0] in ('enable', 'restart'): active.touch()
elif command == 'mv':
    if failure == 'old-move' and arguments[-1].endswith('/app'):
        sys.exit(74)
    sys.exit(subprocess.run(['/usr/bin/mv', *arguments]).returncode)
elif command == 'getent':
    sys.exit(2)
elif command == 'tar':
    if '-C' in arguments:
        destination = pathlib.Path(arguments[arguments.index('-C') + 1]).resolve()
        if not destination.is_relative_to(root.resolve()):
            raise RuntimeError('Extraction destination escaped fixture root')
    sys.exit(subprocess.run(['/usr/bin/tar', *arguments]).returncode)
elif command == 'runuser':
    assert arguments[:3] == ['-u', 'adguardhome', '--']
    if '--check-config' in arguments:
        assert arguments[3:5] == [os.environ['TEST_EXECUTABLE_PATH'], '--check-config']
        if os.environ.get('MOCK_ADGUARD_CHECK_EXIT', '0') != '0':
            print('[error] failed to parse configuration file err="fixture"', file=sys.stderr)
            sys.exit(int(os.environ['MOCK_ADGUARD_CHECK_EXIT']))
        print('[info] configuration file is ok')
        sys.exit(0)
    assert arguments[3:] == [os.environ['TEST_EXECUTABLE_PATH'], '--version']
    print('AdGuard Home, version v' + os.environ.get('MOCK_ADGUARD_VERSION', os.environ['TEST_RELEASE_VERSION']))
elif command == 'htpasswd':
    print('fixture-user:fixture-password-hash')
elif command not in ('apt-get', 'id', 'chown', 'useradd', 'userdel', 'groupdel', 'sleep', 'setcap'):
    raise RuntimeError((command, arguments))
'''


class ArchiveFixture(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        for directory in ('bin', 'opt/AetherFlow/packages', 'var/log/aetherflow',
                          'etc/systemd/system', 'install', 'tmp', 'opt', 'var/lib'):
            (self.root / directory).mkdir(parents=True, exist_ok=True)
        for command in ('dpkg', 'curl', 'systemctl', 'getent', 'apt-get', 'id',
                        'chown', 'useradd', 'userdel', 'groupdel', 'sleep', 'setcap', 'htpasswd', 'tar', 'mv', 'runuser'):
            executable = self.root / 'bin' / command
            executable.write_text(HOST_COMMAND.replace('__AF_TESTS_DIR__', str(Path(__file__).resolve().parent)))
            executable.chmod(0o755)
        python = self.root / 'bin/python3'
        python.write_text('''#!/usr/bin/python3
import os, pathlib, subprocess, sys
source = sys.stdin.read()
if 'Local DNS lookup probe failed' in source:
    (pathlib.Path(os.environ['TEST_ROOT']) / 'dns-probe-port').write_text(sys.argv[3])
    if len(sys.argv) > 7:
        (pathlib.Path(os.environ['TEST_ROOT']) / 'dns-probe-host').write_text(sys.argv[7])
    raise SystemExit(int(os.environ.get('MOCK_DNS_EXIT', '0')))
if os.environ.get('TEST_LEGACY_TARFILE'):
    source = "import tarfile; del tarfile.data_filter\\n" + source
if 'Identity/Wizard' not in source and 'auth/createAdmin' not in source:
    raise SystemExit(subprocess.run(['/usr/bin/python3', *sys.argv[1:]], input=source, text=True).returncode)
''')
        python.chmod(0o755)
        source = read_common_sh_source()
        helpers = source[source.index('command_exists()'):source.index('lock_path()')]
        helpers += common_functions('systemd_unit_inactive', 'stop_systemd_unit',
                                    'purge_systemd_unit', 'purge_system_user',
                                    'verify_systemd_service_active', 'wait_for_service_ready',
                                    'af_write_failure_receipt', 'derive_app_password')
        helpers = self.rebase(helpers)
        stubs = '''set -euo pipefail
AF_ALLOW_VERSION_FALLBACK=1
export AF_ALLOW_VERSION_FALLBACK
MASTER_USER=fixture-user
MASTER_PASS=fixture-password
require_root() { :; }
log_info() { printf '%s\\n' "$*" >> "$LOGFILE"; }
log_warn() { printf '%s\\n' "$*" >> "$LOGFILE"; }
print_error() { printf '%s\\n' "$*" >&2; }
print_warn() { printf '%s\\n' "$*" >&2; }
report_progress() { printf '%s\\n' "$*" >> "$TEST_ROOT/progress"; }
github_latest_tag() { printf '%s\\n' "${AF_TARGET_VERSION:-$TEST_RELEASE_VERSION}"; }
seed_servarr_master_user() { printf '%s\\n' "$*" >> "$TEST_ROOT/credentials-seed"; }
write_lock() { printf 'installed\\n' > "$TEST_ROOT/install/.$1.lock"; INSTALL_COMMITTED=true; [[ -z "${AF_ARCHIVE_BACKUP:-}" ]] || rm -f "$AF_ARCHIVE_BACKUP/.af-archive-pending"; }
remove_lock() { rm -f "$TEST_ROOT/install/.$1.lock"; }
'''
        (self.root / 'opt/AetherFlow/packages/common.sh').write_text(stubs + helpers)

    def rebase(self, source):
        return replace_paths_once(source, [(prefix, str(self.root) + prefix) for prefix in
            ('/opt', '/etc/', '/var/', '/tmp/', '/run/', '/install', '/home/', '/usr/local/')])

    def file(self, relative, contents):
        target = self.root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(contents)
        return target

    def prepare(self, package, existing=False):
        title, _ = APPLICATIONS.get(package, (package, None))
        archive_root = self.root / 'archive' / title
        archive_root.mkdir(parents=True, exist_ok=True)
        executable_name = EXECUTABLES.get(package, title)
        executable = archive_root / executable_name
        executable.write_text('#!/bin/sh\nprintf "fixture executable\\n"\n')
        executable.chmod(0o755)
        (archive_root / 'release').write_text('new code')
        if package == 'readarr':
            (archive_root / 'Readarr.dll').write_text('0.4.12.2738\n')
        if package == 'jackett':
            (archive_root / 'jackett.deps.json').write_text(json.dumps({'libraries': {'jackett/2.1.0': {}}}))
        with tarfile.open(self.root / 'release.tar.gz', 'w:gz') as archive:
            if package in FLAT_ARCHIVES:
                for entry in archive_root.iterdir():
                    archive.add(entry, arcname=entry.name)
            else:
                archive.add(archive_root, arcname=title)
        if existing:
            self.file(f'opt/{title}/release', 'old code')
            self.file(f'opt/{title}/{executable_name}', 'old executable')
            self.file(f'opt/{title}/.af-version', 'old-version')
            if package == 'readarr':
                self.file(f'opt/{title}/Readarr.dll', '0.4.12.2738\n')
            self.persistent_files(package, 'existing database')
            self.file(f'etc/systemd/system/{package}.service', 'old unit')
            self.file(f'install/.{package}.lock', 'old marker')
            self.file(f'active-{package}', '')

    def persistent_files(self, package, database_contents):
        if package == 'adguardhome':
            database_path, config_path = 'opt/AdGuardHome/data/sessions.db', 'opt/AdGuardHome/AdGuardHome.yaml'
            contents = 'users:\n  - name: operator\n    password: retained-fixture-key\nhttp:\n  address: 127.0.0.1:19876\n'
        elif package == 'librespeed':
            database_path, config_path = 'opt/librespeed/speedtest.db', 'opt/librespeed/settings.toml'
            contents = 'listen_port=19876\npassword="retained-fixture-key"\n'
        elif package == 'navidrome':
            database_path, config_path = 'var/lib/navidrome/navidrome.db', 'var/lib/navidrome/navidrome.toml'
            contents = 'Port = 19876\nMusicFolder = "/operator/music"\nPasswordEncryptionKey = "retained-fixture-key"\n'
        elif package == 'ombi':
            database_path, config_path = 'etc/Ombi/Ombi.db', 'etc/Ombi/appsettings.json'
            contents = '{"operatorSecret":"retained-fixture-key"}\n'
        elif package == 'qui':
            database_path, config_path = 'var/lib/qui/qui.db', 'var/lib/qui/config.toml'
            contents = 'port = 19876\nsessionSecret = "retained-fixture-key"\n'
        else:
            database_path, config_path = f'var/lib/{package}/app.db', f'var/lib/{package}/config.xml'
            contents = '<Config><Port>19876</Port><ApiKey>retained-fixture-key</ApiKey></Config>'
        return self.file(database_path, database_contents), self.file(config_path, contents)

    def database_path(self, package):
        return self.root / {
            'adguardhome': 'opt/AdGuardHome/data/sessions.db',
            'librespeed': 'opt/librespeed/speedtest.db',
            'navidrome': 'var/lib/navidrome/navidrome.db',
            'ombi': 'etc/Ombi/Ombi.db',
            'qui': 'var/lib/qui/qui.db',
        }.get(package, f'var/lib/{package}/app.db')

    def run_script(self, package, action='install', **overrides):
        source = (ROOT / f'packages/package/{action}/{action}package-{package}').read_text()
        script = self.root / 'script'
        rebased = self.rebase(source)
        remaining = rebased.replace(str(self.root), '__FIXTURE__')
        self.assertIsNone(re.search(r'(?<![\w/])/(?:opt|etc|var|tmp|install|home)(?=[/\s\"\'])', remaining))
        script.write_text(rebased)
        title = APPLICATIONS.get(package, (package, None))[0]
        environment = {**os.environ, 'PATH': f'{self.root}/bin:{os.environ["PATH"]}',
                       'TEST_ROOT': str(self.root), 'TEST_APP': package,
                       'TEST_TITLE': title, 'TEST_EXECUTABLE': EXECUTABLES.get(package, title),
                       'TEST_RELEASE_VERSION': '2.1.0' if package in ('jackett', 'adguardhome') else 'fixture-2.0',
                       'TEST_DATABASE': str(self.database_path(package)),
                       'TEST_EXECUTABLE_PATH': str(self.root / ('usr/local/bin/qui' if package == 'qui' else f'opt/{title}/{EXECUTABLES.get(package, title)}')),
                       'AETHERFLOW_SKIP_PROVENANCE_VERIFY': '1',
                       'AF_APP_PORT': '19876', 'AF_PACKAGE_ACTION': 'install', **overrides}
        archive = self.root / 'release.tar.gz'
        if archive.is_file() and 'AF_DOWNLOAD_SHA256' not in overrides:
            environment['AF_DOWNLOAD_SHA256'] = hashlib.sha256(archive.read_bytes()).hexdigest()
        if package == 'readarr' and archive.is_file():
            readarr_archive = self.root / 'tmp/readarr-verified.tar.gz'
            shutil.copyfile(archive, readarr_archive)
            environment.setdefault('AF_READARR_VERIFIED_ARCHIVE', str(readarr_archive))
            environment.setdefault('AF_READARR_SHA256', hashlib.sha256(archive.read_bytes()).hexdigest())
        environment.setdefault('AF_ALLOW_VERSION_FALLBACK', '1')
        result = subprocess.run(['bash', str(script)], env=environment,
                                capture_output=True, text=True, timeout=30)
        if evidence := os.environ.get('AF_LIFECYCLE_FIXTURE_EVIDENCE'):
            with Path(evidence).open('a') as output:
                output.write(json.dumps({'package_id': package, 'action': action,
                    'lifecycle_action': environment['AF_PACKAGE_ACTION'],
                    'architecture': environment.get('TEST_ARCH', 'amd64'),
                    'purge': environment.get('DELETE_DATA', 'false'),
                    'failure_injection': environment.get('FAIL_STAGE', ''),
                    'source_sha256': hashlib.sha256(source.encode()).hexdigest(),
                    'test': self.id(), 'exit_status': result.returncode}) + '\n')
        return result

    def assert_success(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


class ServarrLifecycleTests(ArchiveFixture):
    def test_each_application_install_update_remove_reinstall_and_purge(self):
        for package, (title, api_version) in APPLICATIONS.items():
            with self.subTest(package=package):
                self.prepare(package)
                self.assert_success(self.run_script(package))
                self.assertEqual((self.root / f'opt/{title}/release').read_text(), 'new code')
                if api_version:
                    self.assertIn(f'{package} 19876 {api_version}',
                                  (self.root / 'credentials-seed').read_text())
                database, config = self.persistent_files(package, 'retained database')
                self.assert_success(self.run_script(package, AF_PACKAGE_ACTION='update'))
                self.assertEqual(database.read_text(), 'retained database')
                self.assertIn('retained-fixture-key', config.read_text())
                self.assert_success(self.run_script(package, 'remove'))
                self.assertFalse((self.root / f'opt/{title}/{EXECUTABLES.get(package, title)}').exists())
                self.assertFalse((self.root / f'install/.{package}.lock').exists())
                self.assertEqual(database.read_text(), 'retained database')
                self.assert_success(self.run_script(package))
                self.assertEqual(database.read_text(), 'retained database')
                self.assertIn('retained-fixture-key', config.read_text())
                self.assert_success(self.run_script(package, 'remove', DELETE_DATA='true'))
                self.assertFalse(database.parent.exists())
                self.assertFalse(list((self.root / 'opt').glob(f'{title}.af-backup.??????')))

    def test_each_failed_activation_restores_previous_code_state_unit_and_marker(self):
        for package, (title, _) in APPLICATIONS.items():
            with self.subTest(package=package):
                self.prepare(package, existing=True)
                result = self.run_script(package, AF_PACKAGE_ACTION='update', FAIL_STAGE='activation')
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual((self.root / f'opt/{title}/release').read_text(), 'old code')
                self.assertEqual(self.database_path(package).read_text(), 'existing database')
                self.assertEqual((self.root / f'etc/systemd/system/{package}.service').read_text(), 'old unit')
                self.assertEqual((self.root / f'install/.{package}.lock').read_text(), 'old marker')

    def test_each_failed_readiness_cannot_publish_new_installation(self):
        for package, (title, _) in APPLICATIONS.items():
            with self.subTest(package=package):
                self.prepare(package)
                result = self.run_script(package, FAIL_STAGE='readiness')
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertFalse((self.root / f'install/.{package}.lock').exists())

    def test_each_download_and_archive_failure_preserves_existing_application(self):
        for package, (title, _) in APPLICATIONS.items():
            if package == 'readarr':
                continue
            for failure in ('download', 'archive'):
                with self.subTest(package=package, failure=failure):
                    self.prepare(package, existing=True)
                    result = self.run_script(package, FAIL_STAGE=failure)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual((self.root / f'opt/{title}/release').read_text(), 'old code')
                    self.assertEqual(self.database_path(package).read_text(), 'existing database')

    def test_each_application_architecture_mapping_and_unsupported_architecture(self):
        for package in APPLICATIONS:
            for architecture, asset in (('amd64', 'x64'), ('arm64', 'arm64'), ('armhf', 'arm')):
                with self.subTest(package=package, architecture=architecture):
                    self.prepare(package)
                    (self.root / 'commands.jsonl').unlink(missing_ok=True)
                    self.assert_success(self.run_script(package, TEST_ARCH=architecture))
                    commands = [json.loads(line) for line in
                                (self.root / 'commands.jsonl').read_text().splitlines()]
                    if package == 'readarr':
                        # Retired Readarr admits these architectures with a pinned
                        # local archive or retained runtime and has no network asset URL.
                        self.assertIn(['dpkg', '--print-architecture'], commands)
                        self.assertFalse(any(command[0] == 'curl' and any(
                            argument.startswith(('http://', 'https://'))
                            and not argument.startswith('http://127.0.0.1:')
                            for argument in command[1:]) for command in commands))
                        self.assertEqual((self.root / 'opt/Readarr/.af-version').read_text().strip(),
                                         '0.4.12.2738')
                        continue
                    expected = f'arch={asset}'
                    if package in ('sonarr', 'ombi'):
                        expected = f'linux-{asset}'
                    elif package in ('radarr', 'lidarr', 'prowlarr'):
                        expected = f'linux-core-{asset}'
                    elif package in ('adguardhome', 'navidrome', 'librespeed'):
                        expected = {'amd64': 'linux_amd64', 'arm64': 'linux_arm64', 'armhf': 'linux_armv7'}[architecture]
                    elif package == 'jackett':
                        expected = {'amd64': 'AMDx64', 'arm64': 'ARM64', 'armhf': 'ARM32'}[architecture]
                    self.assertTrue(any(command[0] == 'curl' and
                        any(expected in argument for argument in command) for command in commands))
            result = self.run_script(package, TEST_ARCH='riscv64')
            self.assertNotEqual(result.returncode, 0)

    def test_partial_tar_member_cannot_overwrite_any_previous_executable(self):
        for package, (title, _) in APPLICATIONS.items():
            with self.subTest(package=package):
                self.prepare(package, existing=True)
                contents = io.BytesIO()
                with tarfile.open(fileobj=contents, mode='w', format=tarfile.USTAR_FORMAT) as archive:
                    executable_name = EXECUTABLES.get(package, title)
                    executable = tarfile.TarInfo(executable_name if package in FLAT_ARCHIVES else f'{title}/{executable_name}')
                    payload = b'new executable from a truncated release'
                    executable.size = len(payload)
                    executable.mode = 0o755
                    archive.addfile(executable, io.BytesIO(payload))
                    incomplete = tarfile.TarInfo('truncated-member')
                    incomplete.size = 8192
                    archive.addfile(incomplete, io.BytesIO(b'x' * incomplete.size))
                (self.root / 'release.tar.gz').write_bytes(gzip.compress(contents.getvalue()[:1552]))
                result = self.run_script(package, AF_PACKAGE_ACTION='update')
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual((self.root / f'opt/{title}/{EXECUTABLES.get(package, title)}').read_text(), 'old executable')
                self.assertEqual(self.database_path(package).read_text(), 'existing database')
                self.assertEqual((self.root / f'install/.{package}.lock').read_text(), 'old marker')

    def test_failed_old_tree_move_does_not_delete_original_application(self):
        self.prepare('sonarr', existing=True)
        result = self.run_script('sonarr', FAIL_STAGE='old-move')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((self.root / 'opt/Sonarr/Sonarr').read_text(), 'old executable')
        self.assertEqual(self.database_path('sonarr').read_text(), 'existing database')

    def test_termination_restores_previous_application_and_database(self):
        self.prepare('navidrome', existing=True)
        media = self.file('var/lib/navidrome/music/precious.flac', 'retained media')
        inode = media.stat().st_ino
        result = self.run_script('navidrome', FAIL_STAGE='signal')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((self.root / 'opt/navidrome/navidrome').read_text(), 'old executable')
        self.assertEqual(self.database_path('navidrome').read_text(), 'existing database')
        self.assertEqual(media.stat().st_ino, inode)
        backup, = (self.root / 'opt').glob('navidrome.af-backup.??????')
        self.assertEqual(backup.stat().st_mode & 0o777, 0o700)
        self.assertFalse(any(path.name == 'music' for path in backup.rglob('*')))

    def test_purge_does_not_follow_foreign_or_symlink_backups(self):
        self.prepare('adguardhome', existing=True)
        foreign = self.file('opt/AdGuardHome.af-backup.ABCDEF/.af-archive-owner', 'different-app')
        secret = self.file('foreign-data/secret', 'never purge another application')
        (self.root / 'opt/AdGuardHome.af-backup.GHIJKL').symlink_to(secret.parent, target_is_directory=True)
        self.assert_success(self.run_script('adguardhome', 'remove', DELETE_DATA='true'))
        self.assertTrue(foreign.exists())
        self.assertEqual(secret.read_text(), 'never purge another application')

    def test_interrupted_snapshot_blocks_retry_without_destroying_recovery_files(self):
        self.prepare('radarr', existing=True)
        self.file('opt/Radarr.af-backup.ABCDEF/.af-archive-owner', 'radarr\n')
        pending = self.file('opt/Radarr.af-backup.ABCDEF/.af-archive-pending', '')
        recovered = self.file('opt/Radarr.af-backup.ABCDEF/app/Radarr', 'recovery executable')
        result = self.run_script('radarr', AF_PACKAGE_ACTION='update')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('needs recovery', result.stderr)
        self.assertTrue(pending.exists())
        self.assertEqual(recovered.read_text(), 'recovery executable')
        self.assertEqual((self.root / 'opt/Radarr/Radarr').read_text(), 'old executable')

    def test_invalid_executable_and_escaping_archive_fail_before_service_stop(self):
        for name, mode, link in [('Sonarr/Sonarr', 0o644, None),
                                 ('Sonarr/not-the-executable', 0o755, None),
                                 ('Sonarr/Sonarr', 0o755, '/etc/passwd')]:
            with self.subTest(name=name, mode=mode, link=link):
                self.prepare('sonarr', existing=True)
                with tarfile.open(self.root / 'release.tar.gz', 'w:gz') as archive:
                    member = tarfile.TarInfo(name)
                    member.mode = mode
                    if link:
                        member.type, member.linkname = tarfile.SYMTYPE, link
                    else:
                        member.size = 4
                    archive.addfile(member, None if link else io.BytesIO(b'code'))
                (self.root / 'commands.jsonl').unlink(missing_ok=True)
                result = self.run_script('sonarr')
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual((self.root / 'opt/Sonarr/Sonarr').read_text(), 'old executable')
                commands = [json.loads(line) for line in (self.root / 'commands.jsonl').read_text().splitlines()]
                self.assertFalse(any(command[0] == 'systemctl' and 'stop' in command for command in commands))

    def test_stop_refusal_cannot_replace_live_application(self):
        for package, (title, _) in APPLICATIONS.items():
            with self.subTest(package=package):
                self.prepare(package, existing=True)
                result = self.run_script(package, FAIL_STAGE='stop')
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue((self.root / f'active-{package}').exists())
                self.assertEqual((self.root / f'opt/{title}/{EXECUTABLES.get(package, title)}').read_text(), 'old executable')

    def test_conservative_extraction_fallback_without_python_security_backport(self):
        self.prepare('radarr', existing=True)
        self.assert_success(self.run_script('radarr', TEST_LEGACY_TARFILE='1'))
        self.assertIn('fixture executable', (self.root / 'opt/Radarr/Radarr').read_text())


class QuiLifecycleTests(ArchiveFixture):
    def prepare_qui(self):
        self.prepare('qui')
        with tarfile.open(self.root / 'release.tar.gz', 'w:gz') as archive:
            archive.add(self.root / 'archive/qui/qui', arcname='qui')
        self.file('usr/local/bin/qui', '#!/bin/sh\nprintf "old executable\\n"\n').chmod(0o755)
        self.persistent_files('qui', 'retained database')
        self.file('etc/systemd/system/qui.service', 'old unit')
        self.file('install/.qui.lock', 'old marker')
        self.file('active-qui', '')

    def test_acquisition_and_stop_failure_keep_previous_binary_service_and_secrets(self):
        for failure in ('download', 'archive', 'stop'):
            with self.subTest(failure=failure):
                self.prepare_qui()
                result = self.run_script('qui', AF_PACKAGE_ACTION='update', FAIL_STAGE=failure)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('old executable', (self.root / 'usr/local/bin/qui').read_text())
                self.assertTrue((self.root / 'active-qui').exists())
                self.assertEqual(self.database_path('qui').read_text(), 'retained database')

    def test_late_activation_failure_restores_binary_unit_database_and_marker(self):
        self.prepare_qui()
        result = self.run_script('qui', AF_PACKAGE_ACTION='update', FAIL_STAGE='activation')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('old executable', (self.root / 'usr/local/bin/qui').read_text())
        self.assertEqual(self.database_path('qui').read_text(), 'retained database')
        self.assertEqual((self.root / 'etc/systemd/system/qui.service').read_text(), 'old unit')
        self.assertEqual((self.root / 'install/.qui.lock').read_text(), 'old marker')
        self.assertTrue((self.root / 'active-qui').exists())

    def test_update_retained_remove_reinstall_and_purge(self):
        self.prepare_qui()
        self.assert_success(self.run_script('qui', AF_PACKAGE_ACTION='update'))
        self.assertIn('fixture executable', (self.root / 'usr/local/bin/qui').read_text())
        self.assert_success(self.run_script('qui', 'remove'))
        self.assertFalse((self.root / 'usr/local/bin/qui').exists())
        self.assertEqual(self.database_path('qui').read_text(), 'retained database')
        self.assert_success(self.run_script('qui'))
        self.assertEqual(self.database_path('qui').read_text(), 'retained database')
        self.assertIn('retained-fixture-key', (self.root / 'var/lib/qui/config.toml').read_text())
        self.assert_success(self.run_script('qui', 'remove', DELETE_DATA='true'))
        self.assertFalse(self.database_path('qui').exists())
        self.assertFalse(list((self.root / 'usr/local/bin').glob('qui.af-backup.??????')))


class GitHubReleaseDigestAndDnsHandoffTests(ArchiveFixture):
    def test_managed_servarr_archives_resolve_exact_release_across_branches(self):
        repo_map = {
            'sonarr': ('Sonarr/Sonarr', 'Sonarr', 'develop', 'linux'),
            'radarr': ('Radarr/Radarr', 'Radarr', 'master', 'linux-core'),
            'lidarr': ('Lidarr/Lidarr', 'Lidarr', 'develop', 'linux-core'),
            'prowlarr': ('Prowlarr/Prowlarr', 'Prowlarr', 'master', 'linux'),
        }
        for package, (repo, title, branch, platform) in repo_map.items():
            with self.subTest(package=package):
                self.setUp()
                self.prepare(package)
                archive_bytes = (self.root / 'release.tar.gz').read_bytes()
                archive_digest = hashlib.sha256(archive_bytes).hexdigest()
                target_ver = '9.8.7.6543'
                asset_name = f'{title}.{branch}.{target_ver}.{platform}-x64.tar.gz'
                asset_url = f'https://github.com/{repo}/releases/download/v{target_ver}/{asset_name}'
                release_json = {
                    'tag_name': f'v{target_ver}',
                    'body': 'release notes ' * 12_000,
                    'assets': [{
                        'name': asset_name,
                        'browser_download_url': asset_url,
                        'digest': f'sha256:{archive_digest}',
                    }],
                }
                (self.root / 'release-api.json').write_text(json.dumps(release_json))
                curl_mock = self.root / 'bin/curl'
                curl_mock.write_text('''#!/usr/bin/python3
import json, os, pathlib, shutil, sys
root = pathlib.Path(os.environ['TEST_ROOT'])
args = sys.argv[1:]
with (root / 'commands.jsonl').open('a') as fh:
    fh.write(json.dumps(['curl', *args]) + '\\n')
url = next((a for a in args if a.startswith('http')), '')
if 'api.github.com/repos/' in url:
    (root / 'curl-config').write_text(sys.stdin.read() if '-K' in args else '')
    print((root / 'release-api.json').read_text())
elif '-o' in args:
    out = pathlib.Path(args[args.index('-o') + 1])
    shutil.copyfile(root / 'release.tar.gz', out)
else:
    print('{"status":"OK"}')
''')
                curl_mock.chmod(0o755)
                result = self.run_script(
                    package,
                    AF_TARGET_VERSION=target_ver,
                    AF_GITHUB_TOKEN='ghp_test_token_123',
                    AF_DOWNLOAD_SHA256=archive_digest,
                )
                self.assert_success(result)
                commands = [json.loads(line) for line in (self.root / 'commands.jsonl').read_text().splitlines()]
                api_calls = [c for c in commands if c[0] == 'curl' and any('api.github.com' in a for a in c)]
                self.assertTrue(api_calls)
                self.assertIn('-K', api_calls[0])
                self.assertIn('Authorization: Bearer ghp_test_token_123', (self.root / 'curl-config').read_text())
                self.assertFalse(any('ghp_test_token_123' in a for c in commands for a in c))
                dl_calls = [c for c in commands if c[0] == 'curl' and any(asset_url == a for a in c)]
                self.assertTrue(dl_calls, commands)
                self.assertFalse(any('servarr.com' in a for c in commands for a in c))

    def test_verify_download_sha256_uses_github_token_and_rejects_mismatched_digest(self):
        payload = self.file('tmp/sample.tar.gz', 'fixture-tarball-payload')
        digest = hashlib.sha256(payload.read_bytes()).hexdigest()
        curl_mock = self.root / 'bin/curl'
        curl_mock.write_text('''#!/usr/bin/python3
import json, os, pathlib, sys
root = pathlib.Path(os.environ['TEST_ROOT'])
args = sys.argv[1:]
with (root / 'api-calls.jsonl').open('a') as fh:
    fh.write(json.dumps(args) + '\\n')
(root / 'curl-config').write_text(sys.stdin.read() if '-K' in args else '')
print(os.environ['MOCK_RELEASE_JSON'])
''')
        curl_mock.chmod(0o755)
        common_sh = self.root / 'opt/AetherFlow/packages/common.sh'
        url = 'https://github.com/Radarr/Radarr/releases/download/v7.0.3.10918/Radarr.master.7.0.3.10918.linux-core-x64.tar.gz'
        good_json = json.dumps({'assets': [{'name': 'Radarr.master.7.0.3.10918.linux-core-x64.tar.gz', 'browser_download_url': url, 'digest': f'sha256:{digest}'}]})
        bad_json = json.dumps({'assets': [{'name': 'Radarr.master.7.0.3.10918.linux-core-x64.tar.gz', 'browser_download_url': url, 'digest': 'sha256:' + ('0' * 64)}]})
        ok = subprocess.run(
            ['bash', '-c', f'source "{common_sh}"; verify_download_sha256 "{payload}" radarr "{url}"'],
            env={**os.environ, 'PATH': f'{self.root}/bin:{os.environ["PATH"]}', 'TEST_ROOT': str(self.root),
                 'LOGFILE': str(self.root / 'var/log/aetherflow/test.log'),
                 'AF_GITHUB_TOKEN': 'tok-abc', 'MOCK_RELEASE_JSON': good_json},
            capture_output=True, text=True,
        )
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        calls = [json.loads(line) for line in (self.root / 'api-calls.jsonl').read_text().splitlines()]
        self.assertIn('-K', calls[0])
        self.assertFalse(any('tok-abc' in a for c in calls for a in c))
        self.assertIn('Authorization: Bearer tok-abc', (self.root / 'curl-config').read_text())

        bad = subprocess.run(
            ['bash', '-c', f'source "{common_sh}"; verify_download_sha256 "{payload}" radarr "{url}"'],
            env={**os.environ, 'PATH': f'{self.root}/bin:{os.environ["PATH"]}', 'TEST_ROOT': str(self.root),
                 'LOGFILE': str(self.root / 'var/log/aetherflow/test.log'),
                 'AF_GITHUB_TOKEN': 'tok-abc', 'MOCK_RELEASE_JSON': bad_json},
            capture_output=True, text=True,
        )
        self.assertNotEqual(bad.returncode, 0)

    def test_adguardhome_requires_the_exact_release_and_binary_version(self):
        self.prepare('adguardhome', existing=True)
        version = self.root / 'opt/AdGuardHome/.af-version'
        executable = self.root / 'opt/AdGuardHome/AdGuardHome'
        marker = self.root / 'install/.adguardhome.lock'

        unavailable = self.run_script('adguardhome', AF_TARGET_VERSION='2.1.0', FAIL_STAGE='download')
        self.assertNotEqual(unavailable.returncode, 0, unavailable.stdout + unavailable.stderr)
        calls = [json.loads(line) for line in (self.root / 'commands.jsonl').read_text().splitlines()]
        self.assertTrue(any('releases/download/v2.1.0/' in arg for call in calls for arg in call))
        self.assertFalse(any('static.adguard.com' in arg for call in calls for arg in call))
        self.assertFalse(list((self.root / 'var/tmp').glob('agh-*.tar.gz')))

        mismatch = self.run_script('adguardhome', AF_TARGET_VERSION='2.1.0', MOCK_ADGUARD_VERSION='2.2.0')
        self.assertNotEqual(mismatch.returncode, 0, mismatch.stdout + mismatch.stderr)
        self.assertIn('executable did not report the selected version 2.1.0', mismatch.stderr)
        self.assertEqual(executable.read_text(), 'old executable')
        self.assertEqual(version.read_text(), 'old-version')
        self.assertEqual(marker.read_text(), 'old marker')
        self.assertTrue((self.root / 'active-adguardhome').exists())

        self.assert_success(self.run_script('adguardhome', AF_TARGET_VERSION='2.1.0'))
        self.assertEqual(version.read_text().strip(), '2.1.0')

    def test_adguardhome_dns_handoff_and_failed_probe_rollback(self):
        self.prepare('adguardhome')
        self.file('etc/systemd/resolved.conf', '[Resolve]\n')
        stub_dir = self.root / 'run/systemd/resolve'
        stub_dir.mkdir(parents=True, exist_ok=True)
        (stub_dir / 'stub-resolv.conf').write_text('nameserver 127.0.0.53\n')
        (stub_dir / 'resolv.conf').write_text('nameserver 1.1.1.1\n')
        resolv_conf = self.root / 'etc/resolv.conf'
        resolv_conf.symlink_to('../run/systemd/resolve/stub-resolv.conf')

        failed = self.run_script('adguardhome', MOCK_DNS_EXIT='1')
        self.assertNotEqual(failed.returncode, 0)
        self.assertTrue(resolv_conf.is_symlink())
        self.assertEqual(os.readlink(resolv_conf), '../run/systemd/resolve/stub-resolv.conf')
        self.assertFalse((self.root / 'etc/systemd/resolved.conf.d/aetherflow-adguardhome.conf').exists())
        self.assertFalse((self.root / 'etc/aetherflow/dns-backup/adguardhome-resolv.conf.state').exists())
        self.assertFalse((self.root / 'install/.adguardhome.lock').exists())

        ok = self.run_script('adguardhome', MOCK_DNS_EXIT='0')
        self.assert_success(ok)
        self.assertFalse(resolv_conf.is_symlink())
        self.assertEqual(resolv_conf.read_text(), 'nameserver 127.0.0.1\n')
        state_file = self.root / 'etc/aetherflow/dns-backup/adguardhome-resolv.conf.state'
        self.assertTrue(state_file.is_file())
        self.assertEqual(state_file.stat().st_mode & 0o777, 0o600)
        self.assertEqual(json.loads(state_file.read_text()), {'kind': 'symlink', 'target': '../run/systemd/resolve/stub-resolv.conf'})

    def test_adguardhome_allocates_dns_fallback_and_reuses_it_on_reinstall(self):
        self.prepare('adguardhome')
        self.file('etc/systemd/resolved.conf', '[Resolve]\nDNSStubListener=yes\n')
        resolv_conf = self.file('etc/resolv.conf', 'nameserver 127.0.0.1\n')
        ss = self.file('bin/ss', "#!/bin/sh\nprintf '%s\\n' 'udp UNCONN 0 0 0.0.0.0:53 0.0.0.0:*'\n")
        ss.chmod(0o755)
        # Exercise real TCP and UDP availability checks while substituting the port 53 listener.
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp, socket.socket(socket.AF_INET, socket.SOCK_STREAM) as tcp:
            for listener, port in ((udp, 5354), (tcp, 5355)):
                try:
                    listener.bind(('127.0.0.1', port))
                except OSError as exc:
                    if exc.errno != errno.EADDRINUSE:
                        raise
            pinned = self.run_script('adguardhome', AF_DNS_PORT='53')
            self.assertNotEqual(pinned.returncode, 0)
            self.assertIn('DNS port 53 is already in use', pinned.stderr)
            failed = self.run_script('adguardhome', AF_APP_PORT='5356', MOCK_DNS_EXIT='1')
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse((self.root / 'install/.adguardhome.lock').exists())
            self.assertFalse((self.root / 'opt/AdGuardHome/AdGuardHome.yaml').exists())
            self.assert_success(self.run_script('adguardhome', AF_APP_PORT='5356'))

        config = self.root / 'opt/AdGuardHome/AdGuardHome.yaml'
        port = int(re.search(r'(?m)^  port: (\d+)$', config.read_text())[1])
        self.assertIn(port, range(5357, 5400))
        self.assertNotIn('0.0.0.0', config.read_text())
        self.assertIn('address: 127.0.0.1:5356', config.read_text())
        self.assertEqual((self.root / 'dns-probe-port').read_text(), str(port))
        self.assertEqual((self.root / 'dns-probe-host').read_text(), '127.0.0.2')
        self.assertIn(f'Using AdGuard Home DNS port {port}', (self.root / 'progress').read_text())
        self.assertFalse((self.root / 'etc/systemd/system/af-adguard-vpn-dns.service').exists())

        ss.unlink()
        self.assert_success(self.run_script('adguardhome', AF_PACKAGE_ACTION='reinstall', AF_APP_PORT='18080'))
        self.assertIn(f'  port: {port}\n', config.read_text())
        self.assertIn('address: 127.0.0.1:18080', config.read_text())
        self.assertEqual((self.root / 'dns-probe-port').read_text(), str(port))
        self.assertEqual(resolv_conf.read_text(), 'nameserver 127.0.0.1\n')
        self.assertFalse((self.root / 'etc/systemd/resolved.conf.d/aetherflow-adguardhome.conf').exists())
        self.assertFalse((self.root / 'etc/aetherflow/dns-backup/adguardhome-resolv.conf.state').exists())

    def test_adguardhome_unbound_coexistence_uses_port_53_vpn_binds_local_upstream_and_leaves_resolv_conf(self):
        import struct, threading, yaml

        self.prepare('adguardhome')
        self.file('etc/systemd/resolved.conf', '[Resolve]\nDNSStubListener=yes\n')
        resolv_conf = self.file('etc/resolv.conf', 'nameserver 100.100.100.100\nsearch tailnet.ts.net\n')
        self.file('etc/wireguard/wg0.conf', '[Interface]\nAddress = 10.66.66.1/24\nListenPort = 51820\n')
        ss = self.file(
            'bin/ss',
            "#!/bin/sh\n"
            "printf '%s\\n' 'udp UNCONN 0 0 127.0.0.1:53 0.0.0.0:* users:((\"unbound\",pid=123,fd=3))'\n"
            "printf '%s\\n' 'tcp LISTEN 0 256 127.0.0.1:53 0.0.0.0:* users:((\"unbound\",pid=123,fd=4))'\n",
        )
        ss.chmod(0o755)
        ts = self.file(
            'bin/tailscale',
            "#!/bin/sh\n"
            "if [ \"$1\" = ip ] && [ \"$2\" = -4 ]; then printf '100.64.12.34\\n'; exit 0; fi\n"
            "echo \"unexpected tailscale args: $*\" >&2; exit 1\n",
        )
        ts.chmod(0o755)
        ip_bin = self.file(
            'bin/ip',
            "#!/bin/sh\n"
            "printf '%s\\n' '2: eth0    inet 198.51.100.20/24 brd 198.51.100.255 scope global eth0'\n"
            "printf '%s\\n' '2: eth0    inet 192.168.1.50/24 brd 192.168.1.255 scope global eth0'\n"
            "printf '%s\\n' '3: afpeer0 inet 10.200.0.1/24 scope global afpeer0'\n"
            "printf '%s\\n' '4: wg0     inet 10.66.66.1/24 scope global wg0'\n"
            "printf '%s\\n' '5: docker0 inet 172.17.0.1/16 scope global docker0'\n",
        )
        ip_bin.chmod(0o755)

        # Real minimal UDP DNS responder simulating local Unbound on 127.0.0.1.
        srv = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        srv.bind(('127.0.0.1', 0))
        srv.settimeout(5.0)
        probe_port = srv.getsockname()[1]

        def serve_one():
            try:
                data, addr = srv.recvfrom(512)
                if len(data) >= 12:
                    txid = struct.unpack('>H', data[:2])[0]
                    question = data[12:]
                    answer = b'\xc0\x0c' + struct.pack('>HHIH', 1, 1, 60, 4) + socket.inet_aton('127.0.0.1')
                    resp = struct.pack('>HHHHHH', txid, 0x8180, 1, 1, 0, 0) + question + answer
                    srv.sendto(resp, addr)
            except OSError:
                pass
            finally:
                srv.close()

        thread = threading.Thread(target=serve_one, daemon=True)
        thread.start()
        self.addCleanup(thread.join, 2.0)

        self.assert_success(self.run_script('adguardhome', AF_LOCAL_RESOLVER_PROBE_PORT=str(probe_port)))

        cfg = yaml.safe_load((self.root / 'opt/AdGuardHome/AdGuardHome.yaml').read_text())
        self.assertEqual(cfg['dns']['port'], 53)
        self.assertEqual(cfg['dns']['bind_hosts'], ['127.0.0.2', '10.66.66.1', '100.64.12.34', '192.168.1.50'])
        self.assertNotIn('0.0.0.0', cfg['dns']['bind_hosts'])
        self.assertNotIn('127.0.0.1', cfg['dns']['bind_hosts'])
        self.assertNotIn('198.51.100.20', cfg['dns']['bind_hosts'])
        self.assertNotIn('10.200.0.1', cfg['dns']['bind_hosts'])
        self.assertNotIn('172.17.0.1', cfg['dns']['bind_hosts'])
        self.assertEqual(cfg['dns']['upstream_dns'], ['127.0.0.1:53'])
        self.assertEqual(cfg['dns']['bootstrap_dns'], ['1.1.1.1', '9.9.9.9'])
        self.assertEqual(cfg['dns']['fallback_dns'], ['1.1.1.1', '9.9.9.9'])
        # Without schema_version AdGuard Home replays migration 2->3 and rejects list-form bootstrap_dns.
        self.assertEqual(cfg['schema_version'], 29)

        self.assertEqual((self.root / 'dns-probe-port').read_text(), '53')
        self.assertEqual((self.root / 'dns-probe-host').read_text(), '127.0.0.2')
        self.assertEqual(resolv_conf.read_text(), 'nameserver 100.100.100.100\nsearch tailnet.ts.net\n')
        self.assertFalse((self.root / 'etc/systemd/resolved.conf.d/aetherflow-adguardhome.conf').exists())
        self.assertFalse((self.root / 'etc/aetherflow/dns-backup/adguardhome-resolv.conf.state').exists())

        sysctl_file = self.root / 'etc/sysctl.d/99-aetherflow-adguardhome.conf'
        self.assertTrue(sysctl_file.is_file())
        self.assertIn('net.ipv4.ip_nonlocal_bind=1', sysctl_file.read_text())
        unit_text = (self.root / 'etc/systemd/system/adguardhome.service').read_text()
        self.assertIn('wg-quick@wg0.service', unit_text)
        self.assertIn('tailscaled.service', unit_text)

        install_log = Path(self.rebase('/var/log/aetherflow/install-adguardhome.log')).read_text()
        self.assertIn('Admin console → DNS → Add nameserver → Custom → 100.64.12.34, enable Override local DNS', install_log)
        self.assertIn('tailscale set --accept-dns=false', install_log)

    def test_adguardhome_migrates_retained_wildcard_bind_hosts_and_preserves_custom_upstream(self):
        import yaml

        self.prepare('adguardhome', existing=True)
        self.file('etc/wireguard/wg0.conf', '[Interface]\nAddress = 10.66.66.1/24\nListenPort = 51820\n')
        ss = self.file('bin/ss', "#!/bin/sh\nprintf '%s\\n' 'udp UNCONN 0 0 127.0.0.1:53 0.0.0.0:* users:((\"unbound\",pid=5,fd=3))'\n")
        ss.chmod(0o755)
        retained = (
            'bind_host: 127.0.0.1\n'
            'bind_port: 3080\n'
            'http:\n'
            '  address: 127.0.0.1:3080\n'
            'users:\n'
            '  - name: operator\n'
            '    password: retained-fixture-key\n'
            'dns:\n'
            '  bind_hosts:\n'
            '    - 0.0.0.0\n'
            '  port: 53\n'
            '  upstream_dns:\n'
            '    - 9.9.9.9\n'
        )
        cfg_path = self.file('opt/AdGuardHome/AdGuardHome.yaml', retained)

        self.assert_success(self.run_script('adguardhome', AF_PACKAGE_ACTION='reinstall', AF_APP_PORT='18380'))
        cfg = yaml.safe_load(cfg_path.read_text())
        self.assertEqual(cfg['dns']['port'], 53)
        self.assertEqual(cfg['dns']['bind_hosts'], ['127.0.0.2', '10.66.66.1'])
        self.assertNotIn('0.0.0.0', cfg['dns']['bind_hosts'])
        self.assertEqual(cfg['dns']['upstream_dns'], ['9.9.9.9'])
        self.assertEqual(cfg['http']['address'], '127.0.0.1:18380')
        self.assertNotIn('schema_version', cfg)
        install_log = Path(self.rebase('/var/log/aetherflow/install-adguardhome.log')).read_text()
        self.assertIn('Migrated insecure retained AdGuard Home dns.bind_hosts', install_log)

    def test_adguardhome_stamps_schema_version_on_retained_broken_template_config(self):
        import yaml

        self.prepare('adguardhome', existing=True)
        cfg_path = self.file(
            'opt/AdGuardHome/AdGuardHome.yaml',
            'bind_host: 127.0.0.1\nbind_port: 3080\nhttp:\n  address: 127.0.0.1:3080\n'
            'dns:\n  bind_hosts:\n    - 127.0.0.2\n  port: 53\n  upstream_dns:\n    - 127.0.0.1:53\n'
            '  bootstrap_dns:\n    - 1.1.1.1\n    - 9.9.9.9\n',
        )
        self.assert_success(self.run_script('adguardhome', AF_PACKAGE_ACTION='reinstall', AF_APP_PORT='18382'))
        cfg = yaml.safe_load(cfg_path.read_text())
        self.assertEqual(cfg['schema_version'], 29)
        self.assertEqual(cfg['dns']['bootstrap_dns'], ['1.1.1.1', '9.9.9.9'])
        self.assertEqual(cfg['http']['address'], '127.0.0.1:18382')

    def test_adguardhome_keeps_retained_schema_version(self):
        import yaml

        self.prepare('adguardhome', existing=True)
        cfg_path = self.file(
            'opt/AdGuardHome/AdGuardHome.yaml',
            'schema_version: 35\nhttp:\n  address: 127.0.0.1:3080\ndns:\n  bind_hosts:\n    - 127.0.0.2\n  port: 53\n',
        )
        self.assert_success(self.run_script('adguardhome', AF_PACKAGE_ACTION='reinstall', AF_APP_PORT='18381'))
        cfg = yaml.safe_load(cfg_path.read_text())
        self.assertEqual(cfg['schema_version'], 35)
        self.assertEqual(cfg['http']['address'], '127.0.0.1:18381')

    def test_adguardhome_rejected_config_fails_before_service_start(self):
        self.prepare('adguardhome')
        failed = self.run_script('adguardhome', MOCK_ADGUARD_CHECK_EXIT='1')
        self.assertNotEqual(failed.returncode, 0, failed.stdout + failed.stderr)
        self.assertIn('AdGuard Home rejected', failed.stderr)
        self.assertIn('failed to parse configuration file', failed.stderr)
        self.assertFalse((self.root / 'etc/systemd/system/adguardhome.service').exists())
        self.assertFalse((self.root / 'install/.adguardhome.lock').exists())

    def test_adguardhome_switches_wireguard_client_dns_and_restores_on_removal(self):
        self.prepare('adguardhome')
        self.file('etc/wireguard/wg0.conf', '[Interface]\nAddress = 10.66.66.1/24\nListenPort = 51820\n')
        client = self.file(
            'etc/wireguard/client.conf',
            '[Interface]\nPrivateKey = fake-client-key\nAddress = 10.66.66.2/32\nDNS = 1.1.1.1, 9.9.9.9\n\n[Peer]\nPublicKey = fake-server-key\n',
        )
        client.chmod(0o600)

        self.assert_success(self.run_script('adguardhome'))
        self.assertIn('DNS = 10.66.66.1\n', client.read_text())
        self.assertEqual(client.stat().st_mode & 0o777, 0o600)
        self.assertIn('re-import', Path(self.rebase('/var/log/aetherflow/install-adguardhome.log')).read_text())

        self.assert_success(self.run_script('adguardhome', 'remove'))
        self.assertIn('DNS = 1.1.1.1, 9.9.9.9\n', client.read_text())
        self.assertEqual(client.stat().st_mode & 0o777, 0o600)
        self.assertFalse((self.root / 'etc/sysctl.d/99-aetherflow-adguardhome.conf').exists())

    def test_adguardhome_outline_dnat_unit_lifecycle_and_idempotency(self):
        self.prepare('adguardhome')
        self.assert_success(self.run_script('adguardhome'))

        unit = self.root / 'etc/systemd/system/af-adguard-vpn-dns.service'
        helper = self.root / 'usr/local/bin/af-adguard-vpn-dns'
        self.assertTrue(unit.is_file())
        self.assertTrue(helper.is_file())
        self.assertEqual(helper.stat().st_mode & 0o777, 0o755)
        unit_text = unit.read_text()
        self.assertIn('RemainAfterExit=yes', unit_text)
        self.assertIn('After=network-online.target adguardhome.service', unit_text)
        self.assertIn('ExecStart=', unit_text)
        self.assertIn('ExecStop=', unit_text)

        # Exercise the installed helper directly with mocked iptables + id.
        ipt_log = self.root / 'iptables.jsonl'
        ipt_state = self.root / 'iptables-jump'
        mock_ipt = self.file(
            'bin/iptables',
            '#!/usr/bin/python3\n'
            'import json, os, pathlib, sys\n'
            'root = pathlib.Path(os.environ["TEST_ROOT"])\n'
            'args = sys.argv[1:]\n'
            'with (root / "iptables.jsonl").open("a") as fh:\n'
            '    fh.write(json.dumps(args) + "\\n")\n'
            'jump = root / "iptables-jump"\n'
            'if "-C" in args and "OUTPUT" in args:\n'
            '    sys.exit(0 if jump.exists() else 1)\n'
            'if "-A" in args and "OUTPUT" in args:\n'
            '    jump.touch()\n'
            'if "-D" in args and "OUTPUT" in args:\n'
            '    jump.unlink(missing_ok=True)\n'
            'sys.exit(0)\n',
        )
        mock_ipt.chmod(0o755)
        mock_id = self.file(
            'bin/id',
            '#!/bin/sh\n'
            'if [ "${MOCK_OUTLINE_USER:-0}" = 1 ]; then echo 999; exit 0; fi\n'
            'exit 1\n',
        )
        mock_id.chmod(0o755)
        env = {**os.environ, 'PATH': f'{self.root}/bin:{os.environ["PATH"]}', 'TEST_ROOT': str(self.root)}

        # When outlinevpn user does not exist, start skips cleanly without adding DNAT rules.
        res_absent = subprocess.run([str(helper), 'start'], env={**env, 'MOCK_OUTLINE_USER': '0'}, capture_output=True, text=True)
        self.assertEqual(res_absent.returncode, 0, res_absent.stderr)
        self.assertFalse(ipt_state.exists())
        absent_calls = [json.loads(line) for line in ipt_log.read_text().splitlines()]
        self.assertFalse(any('--to-destination' in c for c in absent_calls))

        # When outlinevpn user exists, start adds UDP+TCP DNAT to 127.0.0.2:53 idempotently.
        ipt_log.unlink()
        res_present = subprocess.run([str(helper), 'start'], env={**env, 'MOCK_OUTLINE_USER': '1'}, capture_output=True, text=True)
        self.assertEqual(res_present.returncode, 0, res_present.stderr)
        self.assertTrue(ipt_state.exists())
        calls1 = [json.loads(line) for line in ipt_log.read_text().splitlines()]
        self.assertTrue(any('-p' in c and 'udp' in c and '--uid-owner' in c and 'outlinevpn' in c and '127.0.0.2:53' in c for c in calls1))
        self.assertTrue(any('-p' in c and 'tcp' in c and '--uid-owner' in c and 'outlinevpn' in c and '127.0.0.2:53' in c for c in calls1))
        self.assertEqual(sum(1 for c in calls1 if '-A' in c and 'OUTPUT' in c), 1)

        # Second start does not add duplicate OUTPUT jump.
        ipt_log.unlink()
        res_again = subprocess.run([str(helper), 'start'], env={**env, 'MOCK_OUTLINE_USER': '1'}, capture_output=True, text=True)
        self.assertEqual(res_again.returncode, 0, res_again.stderr)
        calls2 = [json.loads(line) for line in ipt_log.read_text().splitlines()]
        self.assertEqual(sum(1 for c in calls2 if '-A' in c and 'OUTPUT' in c), 0)

        # Stop removes the OUTPUT jump and deletes the chain cleanly.
        ipt_log.unlink()
        res_stop = subprocess.run([str(helper), 'stop'], env={**env, 'MOCK_OUTLINE_USER': '0'}, capture_output=True, text=True)
        self.assertEqual(res_stop.returncode, 0, res_stop.stderr)
        self.assertFalse(ipt_state.exists())
        stop_calls = [json.loads(line) for line in ipt_log.read_text().splitlines()]
        self.assertTrue(any('-D' in c and 'OUTPUT' in c and 'AF_ADGUARD_VPN_DNS' in c for c in stop_calls))
        self.assertTrue(any('-X' in c and 'AF_ADGUARD_VPN_DNS' in c for c in stop_calls))

        # Removing AdGuard removes both the unit and helper script.
        self.assert_success(self.run_script('adguardhome', 'remove'))
        self.assertFalse(unit.exists())
        self.assertFalse(helper.exists())


if __name__ == '__main__':
    unittest.main()
