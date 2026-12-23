#!/usr/bin/env python3
"""Exercise shared Marketplace config helpers against real files."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions


class MarketplaceLifecycleTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='af-marketplace-lifecycle-')
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        helpers = common_functions('safe_config_python', 'validate_config_paths', 'set_config_value')
        common = (
            "set -euo pipefail\n"
            "log_info() { printf '%s\\n' \"$*\" >> \"$LOGFILE\"; }\n"
            "log_warn() { printf '%s\\n' \"$*\" >> \"$LOGFILE\"; }\n"
            "print_error() { printf '%s\\n' \"$*\" >&2; }\n"
            "print_warn() { printf '%s\\n' \"$*\" >&2; }\n"
        )
        self.common = self.root / 'common.sh'
        self.common.write_text(common + helpers, encoding='utf-8')

    def file(self, relative, content):
        target = self.root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding='utf-8')
        return target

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
                updated = config.read_text(encoding='utf-8')
                self.assertIn('17800', updated)
                self.assertIn('keep', updated)
                if kind != 'xml':
                    self.assertIn('1234', updated)


if __name__ == '__main__':
    unittest.main()
