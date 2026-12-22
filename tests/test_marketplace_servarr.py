"""GitHub release asset SHA-256 verification and credential-off-argv checks."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions


class GitHubReleaseDigestAndDnsHandoffTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='af-github-digest-')
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / 'bin').mkdir()
        (self.root / 'var/log/aetherflow').mkdir(parents=True)
        helpers = common_functions('verify_sha256', 'verify_download_sha256')
        stubs = (
            "set -euo pipefail\n"
            "log_info() { printf '%s\\n' \"$*\" >> \"$LOGFILE\"; }\n"
            "log_warn() { printf '%s\\n' \"$*\" >> \"$LOGFILE\"; }\n"
            "print_error() { printf '%s\\n' \"$*\" >&2; }\n"
            "print_warn() { printf '%s\\n' \"$*\" >&2; }\n"
        )
        self.common_sh = self.root / 'common.sh'
        self.common_sh.write_text(stubs + helpers, encoding='utf-8')

    def file(self, relative, contents):
        target = self.root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(contents, encoding='utf-8')
        return target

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
''', encoding='utf-8')
        curl_mock.chmod(0o755)
        url = 'https://github.com/Radarr/Radarr/releases/download/v7.0.3.10918/Radarr.master.7.0.3.10918.linux-core-x64.tar.gz'
        good_json = json.dumps({'assets': [{'name': 'Radarr.master.7.0.3.10918.linux-core-x64.tar.gz', 'browser_download_url': url, 'digest': f'sha256:{digest}'}]})
        bad_json = json.dumps({'assets': [{'name': 'Radarr.master.7.0.3.10918.linux-core-x64.tar.gz', 'browser_download_url': url, 'digest': 'sha256:' + ('0' * 64)}]})
        ok = subprocess.run(
            ['bash', '-c', f'source "{self.common_sh}"; verify_download_sha256 "{payload}" radarr "{url}"'],
            env={**os.environ, 'PATH': f'{self.root}/bin:{os.environ["PATH"]}', 'TEST_ROOT': str(self.root),
                 'LOGFILE': str(self.root / 'var/log/aetherflow/test.log'),
                 'AF_GITHUB_TOKEN': 'tok-abc', 'MOCK_RELEASE_JSON': good_json},
            capture_output=True, text=True,
        )
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        calls = [json.loads(line) for line in (self.root / 'api-calls.jsonl').read_text(encoding='utf-8').splitlines()]
        self.assertIn('-K', calls[0])
        self.assertFalse(any('tok-abc' in a for c in calls for a in c))
        self.assertIn('Authorization: Bearer tok-abc', (self.root / 'curl-config').read_text(encoding='utf-8'))

        bad = subprocess.run(
            ['bash', '-c', f'source "{self.common_sh}"; verify_download_sha256 "{payload}" radarr "{url}"'],
            env={**os.environ, 'PATH': f'{self.root}/bin:{os.environ["PATH"]}', 'TEST_ROOT': str(self.root),
                 'LOGFILE': str(self.root / 'var/log/aetherflow/test.log'),
                 'AF_GITHUB_TOKEN': 'tok-abc', 'MOCK_RELEASE_JSON': bad_json},
            capture_output=True, text=True,
        )
        self.assertNotEqual(bad.returncode, 0)


if __name__ == '__main__':
    unittest.main()
