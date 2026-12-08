"""Real SeedCross scripts with synthetic Git/venv tools and real SQLite state.

Django, pip, systemd, and authentication calls are mocked, not vendor execution.
"""
import contextlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import unittest

import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_servarr import ArchiveFixture, HOST_COMMAND

MANAGE = '''import contextlib, os, pathlib, sqlite3, sys
root = pathlib.Path(os.environ['TEST_ROOT'])
assert os.environ['DJANGO_SETTINGS_MODULE'] == 'af_settings'
if sys.argv[1] == 'migrate':
    database = root / 'var/lib/seedcross/db/db.sqlite3'
    assert database.parent.is_dir()
    with contextlib.closing(sqlite3.connect(database)) as connection, connection:
        connection.execute('CREATE TABLE IF NOT EXISTS fixture_migration (value TEXT)')
        connection.execute("INSERT INTO fixture_migration VALUES ('migration ran')")
    if os.environ.get('FAIL_STAGE') == 'migration': raise SystemExit(75)
elif sys.argv[1] == 'collectstatic':
    static = root / 'var/lib/seedcross/static'
    static.mkdir(parents=True, exist_ok=True)
    (static / 'fixture.css').write_text('fixture static assets')
elif sys.argv[1] == 'shell':
    (root / 'account-bootstrap.py').write_text(sys.stdin.read())
else: raise RuntimeError(sys.argv)
'''

VENV = '''#!/usr/bin/python3
import os, pathlib, subprocess, sys
root = pathlib.Path(os.environ['TEST_ROOT'])
if sys.argv[1:3] == ['-m', 'pip']:
    if os.environ.get('FAIL_STAGE') == 'pip': raise SystemExit(76)
    raise SystemExit(0)
raise SystemExit(subprocess.run(['/usr/bin/python3', *sys.argv[1:]], input=sys.stdin.read(), text=True).returncode)
'''


class SeedCrossLifecycleTests(ArchiveFixture):
    def setUp(self):
        super().setUp()
        self.file('repository/manage.py', MANAGE)
        self.file('repository/requirements.txt', 'synthetic fixture dependencies\n')
        self.file('repository/csui/__init__.py', '')
        self.file('repository/csui/settings.py',
                  'SECRET_KEY = "django-insecure-fixture-not-a-production-secret"\n'
                  'DEBUG = True\nALLOWED_HOSTS = ["*"]\nMIDDLEWARE = []\nDATABASES = {"default": {"NAME": "db/db.sqlite3"}}\n')
        self.file('bin/fixture-venv-python', VENV).chmod(0o755)
        python = self.file('bin/python3', '''#!/usr/bin/python3
import os, pathlib, subprocess, sys
if sys.argv[1:3] == ['-m', 'venv']:
    directory = pathlib.Path(sys.argv[3]) / 'bin'
    directory.mkdir(parents=True)
    (directory / 'python').symlink_to(pathlib.Path(os.environ['TEST_ROOT']) / 'bin/fixture-venv-python')
    raise SystemExit(0)
raise SystemExit(subprocess.run(['/usr/bin/python3', *sys.argv[1:]], input=sys.stdin.read(), text=True).returncode)
''')
        python.chmod(0o755)
        shim = HOST_COMMAND.replace("elif command == 'getent':", '''elif command == 'git':
    if 'clone' in arguments:
        if failure == 'clone': sys.exit(128)
        shutil.copytree(root / 'repository', pathlib.Path(arguments[-1]), dirs_exist_ok=True)
        (pathlib.Path(arguments[-1]) / '.git').mkdir()
    elif 'rev-parse' in arguments: print('fixture-commit')
    else: raise RuntimeError(arguments)
elif command == 'su':
    call = arguments[arguments.index('-c') + 1]
    assert str(root) in call
    sys.exit(subprocess.run(['bash', '-c', call], input=sys.stdin.read(), text=True).returncode)
elif command == 'getent':''')
        for command in ('git', 'su'):
            self.file('bin/' + command, shim).chmod(0o755)
        common = self.root / 'opt/AetherFlow/packages/common.sh'
        with common.open('a') as output:
            output.write('\nload_master_credentials() { :; }\nget_base_domain() { printf "%s" "${TEST_DOMAIN-fixture.example}"; }\n')

    def legacy(self):
        database = self.root / 'opt/seedcross/db/db.sqlite3'
        database.parent.mkdir(parents=True)
        with contextlib.closing(sqlite3.connect(database)) as connection, connection:
            connection.execute('CREATE TABLE operator_history (value TEXT)')
            connection.execute("INSERT INTO operator_history VALUES ('retain cross-seed history')")
        self.file('opt/seedcross/manage.py', 'old source')
        self.file('opt/seedcross/start-seedcross.sh', '#!/bin/sh\nprintf "old executable"\n').chmod(0o755)
        self.file('opt/seedcross/csui/settings.py',
                  'SECRET_KEY = "retained-operator-fixture-secret"\nDEBUG = True\n'
                  'ALLOWED_HOSTS = ["custom.fixture.example"]\n'
                  'CSRF_TRUSTED_ORIGINS = ["https://custom.fixture.example"]\n'
                  'MIDDLEWARE = []\nDATABASES = {"default": {"NAME": "db/db.sqlite3"}}\n')
        self.file('install/.seedcross.lock', 'old marker')
        self.file('etc/systemd/system/seedcross.service', 'old unit')
        self.file('active-seedcross', '')
        return database

    def history(self, database):
        with contextlib.closing(sqlite3.connect(database)) as connection:
            return connection.execute('SELECT value FROM operator_history').fetchone()[0]


    def test_conflicting_legacy_and_retained_databases_fail_closed(self):
        legacy = self.legacy()
        retained = self.file('var/lib/seedcross/db/db.sqlite3', 'different retained database')
        result = self.run_script('seedcross')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(retained.read_text(), 'different retained database')
        self.assertEqual(self.history(legacy), 'retain cross-seed history')
        self.assertEqual((self.root / 'install/.seedcross.lock').read_text(), 'old marker')


    def test_removal_preserves_legacy_sqlite_wal_and_shm_sidecars(self):
        self.legacy()
        self.file('opt/seedcross/db/db.sqlite3-wal', 'fixture WAL sidecar bytes')
        self.file('opt/seedcross/db/db.sqlite3-shm', 'fixture SHM sidecar bytes')
        self.assert_success(self.run_script('seedcross', 'remove'))
        for suffix in ('wal', 'shm'):
            self.assertEqual((self.root / f'var/lib/seedcross/db/db.sqlite3-{suffix}').read_text(),
                             f'fixture {suffix.upper()} sidecar bytes')


if __name__ == '__main__':
    unittest.main()
