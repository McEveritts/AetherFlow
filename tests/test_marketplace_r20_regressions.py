import contextlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_marketplace_catalog_lifecycle_matrix as lifecycle_fixture
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture, ROOT


class RetainedNavidromeTests(unittest.TestCase):
    shell = lifecycle_fixture.R15SharedInstallerRegressions.shell


class SuccessfulBackupRetentionTests(unittest.TestCase):
    shell = lifecycle_fixture.R15SharedInstallerRegressions.shell


class InteractiveRemovalTests(unittest.TestCase):
    def test_normal_remove_never_inherits_ambient_purge_or_lifecycle_action(self):
        source = (ROOT / 'packages/system/af').read_text()
        start = source.index('function _remove() {')
        end = source.index('\nfunction _cli()', start)
        with InstallerFixture('threadfin') as fixture:
            fixture.file('install/.threadfin.lock', '')
            sentinel = fixture.file('operator-data', 'retained\n')
            fixture.file('remove/removepackage-threadfin',
                         'printf "%s|%s|%s\\n" "$AF_LIFECYCLE_ACTION" "$AF_PACKAGE_ACTION" "$DELETE_DATA" > "$AF_FIXTURE_ROOT/remove-contract"\n'
                         'if [[ "$DELETE_DATA" == true ]]; then rm -f "$AF_FIXTURE_ROOT/operator-data"; fi\n')
            program = '''set -euo pipefail
package_root() { printf '%s/remove\\n' "$AF_FIXTURE_ROOT"; }
package_script() { printf '%s/remove/removepackage-%s\\n' "$AF_FIXTURE_ROOT" "$2"; }
whiptail() { printf 'threadfin\\n' >&2; }
_function() { :; }
'''
            program += fixture.rewrite(source[start:end]) + '\n_remove\n'
            for purge in ('true', 'false'):
                with self.subTest(ambient_purge=purge):
                    result = subprocess.run(['bash', '-euc', program], text=True, capture_output=True, timeout=15,
                                            env={**os.environ, 'AF_FIXTURE_ROOT': str(fixture.root),
                                                 'DELETE_DATA': purge, 'AF_LIFECYCLE_ACTION': 'purge', 'AF_PACKAGE_ACTION': 'purge'})
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertEqual((fixture.root / 'remove-contract').read_text(), 'remove|remove|false\n')
                    self.assertEqual(sentinel.read_text(), 'retained\n')


if __name__ == '__main__':
    unittest.main()
