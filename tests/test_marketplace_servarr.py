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


    def test_purge_does_not_follow_foreign_or_symlink_backups(self):
        self.prepare('adguardhome', existing=True)
        foreign = self.file('opt/AdGuardHome.af-backup.ABCDEF/.af-archive-owner', 'different-app')
        secret = self.file('foreign-data/secret', 'never purge another application')
        (self.root / 'opt/AdGuardHome.af-backup.GHIJKL').symlink_to(secret.parent, target_is_directory=True)
        self.assert_success(self.run_script('adguardhome', 'remove', DELETE_DATA='true'))
        self.assertTrue(foreign.exists())
        self.assertEqual(secret.read_text(), 'never purge another application')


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


class GitHubReleaseDigestAndDnsHandoffTests(ArchiveFixture):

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


if __name__ == '__main__':
    unittest.main()
