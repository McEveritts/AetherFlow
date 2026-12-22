"""Exercise configured database recovery against private, socket-only PostgreSQL."""
import contextlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions


HELPERS = common_functions('backup_configured_database', 'restore_configured_database',
                           'snapshot_app_state', 'restore_app_state', 'safe_restore_path_from_backup', 'safe_rm_rf')
PASSWORD = 'configured-fixture-password-not-for-argv'


def postgres_binaries():
    candidates = [Path('/usr/lib/postgresql/17/bin')]
    candidates.extend(sorted(Path('/usr/lib/postgresql').glob('*/bin'), reverse=True))
    if shutil.which('initdb'):
        candidates.append(Path(shutil.which('initdb')).parent)
    return next((directory for directory in candidates
                 if all((directory / command).is_file()
                        for command in ('initdb', 'pg_ctl', 'psql', 'pg_dump'))), None)


class ConfiguredPostgreSQLRecovery(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = postgres_binaries()
        if cls.binary is None:
            raise unittest.SkipTest('PostgreSQL server/client binaries are not installed')
        if os.geteuid() == 0:
            raise unittest.SkipTest('Private PostgreSQL initdb requires an unprivileged test user')
        cls.temporary = tempfile.TemporaryDirectory(prefix='af-pg-', dir=os.environ.get('TMPDIR'))
        cls.addClassCleanup(cls.temporary.cleanup)
        cls.root = Path(cls.temporary.name)
        cls.data = cls.root / 'data'
        cls.socket = cls.root / 'socket'
        cls.socket.mkdir(mode=0o700)
        cls.environment = {key: value for key, value in os.environ.items()
                           if not key.startswith(('PG', 'MYSQL'))}
        cls.environment.update(PATH=str(cls.binary) + os.pathsep + os.environ['PATH'],
                               PGHOST=str(cls.socket), PGPORT='5432', PGUSER='af_test_admin',
                               PGDATABASE='postgres', PGCONNECT_TIMEOUT='5',
                               PGPASSFILE=str(cls.root / 'no-password-file'), PGSERVICEFILE='/dev/null')
        cls.run_command([str(cls.binary / 'initdb'), '-D', str(cls.data), '-U', 'af_test_admin',
                         '--auth-local=trust', '--auth-host=reject', '--no-locale',
                         '--encoding=UTF8', '--no-sync'])
        cls.addClassCleanup(cls.stop_cluster)
        options = (f"-c listen_addresses='' -c unix_socket_directories='{cls.socket}' "
                   '-c unix_socket_permissions=0700 -c shared_buffers=16MB -c max_connections=12')
        cls.run_command([str(cls.binary / 'pg_ctl'), '-D', str(cls.data), '-l', str(cls.root / 'postgres.log'),
                         '-w', '-t', '20', '-o', options, 'start'])
        cls.query('postgres', 'CREATE ROLE af_app LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE; '
                  'CREATE ROLE "af_$af_identity$_owner" LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE; '
                  'CREATE ROLE af_reader LOGIN; CREATE ROLE af_migration_reader; '
                  'CREATE ROLE af_foreign_owner;')
        cls.query('postgres', 'CREATE DATABASE unrelated_app')
        cls.query('unrelated_app', "CREATE TABLE sentinel(value text); INSERT INTO sentinel VALUES ('untouched')")
        cls.query('postgres', 'GRANT CONNECT, TEMPORARY ON DATABASE unrelated_app TO af_app WITH GRANT OPTION; '
                  'GRANT CONNECT ON DATABASE unrelated_app TO af_reader')
        cls.unrelated_metadata = cls.query('postgres', "SELECT row(datdba, datacl, datconnlimit)::text "
                                          "FROM pg_database WHERE datname='unrelated_app'")

    @classmethod
    def run_command(cls, command, *, input=None, check=True, environment=None):
        result = subprocess.run(command, input=input, text=True, capture_output=True,
                                env=environment or cls.environment, timeout=45)
        if check and result.returncode:
            raise AssertionError(f'{command[0]} failed ({result.returncode}):\n{result.stdout}\n{result.stderr}')
        return result

    @classmethod
    def query(cls, database, sql, username='af_test_admin'):
        return cls.run_command([str(cls.binary / 'psql'), '-X', '-q', '-A', '-t', '-w',
                                '-v', 'ON_ERROR_STOP=1', '-U', username, '-d', database],
                               input=sql).stdout.strip()

    @classmethod
    def stop_cluster(cls):
        if (cls.data / 'postmaster.pid').exists():
            cls.run_command([str(cls.binary / 'pg_ctl'), '-D', str(cls.data), '-w', '-t', '20',
                             '-m', 'immediate', 'stop'])

    def ensure_public_schema_owner(self, owner):
        if self.query(self.database, "SELECT pg_get_userbyid(nspowner) FROM pg_namespace WHERE nspname='public'") != 'pg_database_owner':
            self.query(self.database, f'ALTER SCHEMA public OWNER TO "{owner}"')

    def setUp(self):
        self.workspace = self.root / self._testMethodName
        self.workspace.mkdir(mode=0o700)
        self.backup = self.workspace / 'backup'
        self.database = 'configured_app'
        self.query('postgres', f'CREATE DATABASE {self.database} OWNER af_app')
        self.ensure_public_schema_owner('af_app')
        self.query(self.database, "CREATE TABLE retained(id bigserial PRIMARY KEY, value text NOT NULL); "
                   "INSERT INTO retained(value) VALUES ('before');", 'af_app')
        self.identity = self.query('postgres', f"SELECT oid FROM pg_database WHERE datname='{self.database}'")
        wrapper_directory = self.workspace / 'bin'
        wrapper_directory.mkdir()
        wrapper = f'''#!/usr/bin/env python3
import contextlib
import json, os, sys
from pathlib import Path
with open(os.environ['AF_TEST_COMMANDS'], 'a') as output:
    output.write(json.dumps([Path(sys.argv[0]).name, *sys.argv[1:]]) + '\\n')
os.execv(str(Path({str(self.binary)!r}) / Path(sys.argv[0]).name), sys.argv)
'''
        for command in ('pg_dump', 'psql'):
            executable = wrapper_directory / command
            executable.write_text(wrapper)
            executable.chmod(0o700)
        self.helper_environment = {**self.environment, 'AF_TEST_PASSWORD': PASSWORD,
                                   'AF_TEST_COMMANDS': str(self.workspace / 'commands.jsonl'),
                                   'PATH': str(wrapper_directory) + os.pathsep + self.environment['PATH']}
        self.addCleanup(self.drop_configured_database)

    def drop_configured_database(self):
        self.query('postgres', f'DROP DATABASE IF EXISTS {self.database} WITH (FORCE)')

    def tearDown(self):
        self.assertEqual(self.query('unrelated_app', 'SELECT value FROM sentinel'), 'untouched')
        self.assertEqual(self.query('postgres', "SELECT row(datdba, datacl, datconnlimit)::text "
                                    "FROM pg_database WHERE datname='unrelated_app'"), self.unrelated_metadata)

    def helper(self, operation, *, backend='postgres', database=None, backup=None, username='af_app', check=True):
        program = HELPERS + '''
print_error() { printf '%s\\n' "$*" >&2; }
LOGFILE="$2/application.log"
"$1" "$3" "$4" "$5" "$6" "$7" "$AF_TEST_PASSWORD" ""
'''
        script_path = self.workspace / 'helper.sh'
        script_path.write_text(program, encoding='utf-8')
        result = self.run_command(['bash', '-eu', str(script_path), operation, str(self.workspace),
                                   str(backup or self.backup), backend, database or self.database,
                                   str(self.socket), username], check=False, environment=self.helper_environment)
        if check:
            recovery_log = self.backup / 'postgres-recovery.log'
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr +
                             (recovery_log.read_text() if recovery_log.exists() else ''))
        return result

    def assert_identity_preserved(self):
        self.assertEqual(self.query('postgres', f"SELECT oid FROM pg_database WHERE datname='{self.database}'"), self.identity)

    def test_non_createdb_owner_restores_original_schema_and_data(self):
        self.assertEqual(self.query('postgres', "SELECT rolcreatedb OR rolsuper FROM pg_roles WHERE rolname='af_app'"), 'f')
        original_objects = self.query(self.database, "SELECT row('retained'::regclass::oid, 'retained_id_seq'::regclass::oid)::text")
        self.helper('backup_configured_database')
        self.assertEqual(self.query(self.database, "SELECT row('retained'::regclass::oid, 'retained_id_seq'::regclass::oid)::text"), original_objects)
        self.assertEqual(self.query(self.database, 'SELECT value FROM retained', 'af_app'), 'before')
        self.query(self.database, "ALTER TABLE retained ADD COLUMN migrated integer; UPDATE retained SET value='after'", 'af_app')
        self.helper('restore_configured_database')
        self.assertEqual(self.query(self.database, 'SELECT value FROM retained', 'af_app'), 'before')
        self.assertEqual(self.query(self.database, "SELECT count(*) FROM information_schema.columns "
                                    "WHERE table_name='retained' AND column_name='migrated'"), '0')
        self.assertEqual(self.query(self.database, 'SELECT nextval(\'retained_id_seq\')', 'af_app'), '2')
        self.assert_identity_preserved()


    def test_failed_restore_rolls_back_cleanup_data_and_sequence_changes(self):
        self.helper('backup_configured_database')
        self.query(self.database, "UPDATE retained SET value='failed-migration'; "
                   "INSERT INTO retained(value) VALUES ('new-row'); CREATE TABLE migration_only(value integer); "
                   'INSERT INTO migration_only VALUES (41)', 'af_app')
        with (self.backup / 'database.sql').open('a') as output:
            output.write('\nSELECT 1 / 0;\n')
        result = self.helper('restore_configured_database', check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('not committed', result.stderr)
        self.assertEqual(self.query(self.database, 'SELECT value FROM retained ORDER BY id', 'af_app'), 'failed-migration\nnew-row')
        self.assertEqual(self.query(self.database, 'SELECT value FROM migration_only', 'af_app'), '41')
        self.assertEqual(self.query(self.database, "SELECT nextval('retained_id_seq')", 'af_app'), '3')
        self.assert_identity_preserved()

    def test_foreign_owned_objects_fail_preflight_without_publishing_ready_marker(self):
        self.query(self.database, 'CREATE TABLE foreign_owned(value text); ALTER TABLE foreign_owned OWNER TO af_foreign_owner; '
                   "INSERT INTO foreign_owned VALUES ('protected'); GRANT SELECT ON foreign_owned TO af_app")
        result = self.helper('backup_configured_database', check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.backup / '.af-database-ready').exists())
        self.assertEqual(self.query(self.database, 'SELECT value FROM foreign_owned'), 'protected')
        self.assertEqual(self.query(self.database, 'SELECT value FROM retained'), 'before')
        self.assert_identity_preserved()


    def test_backup_and_restore_keep_credentials_off_argv_and_public_logs(self):
        self.helper('backup_configured_database')
        self.helper('restore_configured_database')
        commands = (self.workspace / 'commands.jsonl').read_text()
        self.assertNotIn(PASSWORD, commands)
        self.assertNotIn(PASSWORD, (self.workspace / 'application.log').read_text())
        self.assertNotIn(PASSWORD, (self.backup / 'postgres-recovery.log').read_text())
        self.assertEqual(self.backup.stat().st_mode & 0o777, 0o700)
        for artifact in self.backup.iterdir():
            self.assertEqual(artifact.stat().st_mode & 0o777, 0o600, str(artifact))
            if artifact.suffix == '.sql':
                self.assertNotRegex(artifact.read_text(), r'(?im)^\s*(?:CREATE|DROP)\s+DATABASE\b|\bDROP\s+OWNED\b')
        for command in map(json.loads, commands.splitlines()):
            if command[0] == 'pg_dump':
                self.assertNotIn('--create', command)
                self.assertNotIn('--no-owner', command)
                self.assertNotIn('--no-acl', command)
            else:
                self.assertIn('--no-psqlrc', command)
                self.assertIn('--dbname=configured_app', command)

    def test_legacy_destructive_dump_and_missing_artifacts_fail_closed(self):
        self.helper('backup_configured_database')
        (self.backup / '.af-postgres-ready').unlink()
        (self.backup / 'database.sql').write_text('DROP DATABASE configured_app;')
        result = self.helper('restore_configured_database', check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.query(self.database, 'SELECT value FROM retained'), 'before')
        self.assert_identity_preserved()


    def test_replaced_database_identity_is_rejected_before_cleanup(self):
        self.helper('backup_configured_database')
        self.query('postgres', f'DROP DATABASE {self.database};')
        self.query('postgres', f'CREATE DATABASE {self.database} OWNER af_app')
        self.ensure_public_schema_owner('af_app')
        self.query(self.database, "CREATE TABLE retained(value text); INSERT INTO retained VALUES ('replacement')", 'af_app')
        result = self.helper('restore_configured_database', check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.query(self.database, 'SELECT value FROM retained'), 'replacement')


    def test_unsafe_database_name_and_symlinked_backup_parent_are_rejected(self):
        result = self.helper('backup_configured_database', database='configured_app; DROP DATABASE unrelated_app', check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.backup.exists())
        parent = self.workspace / 'linked'
        parent.symlink_to(self.workspace, target_is_directory=True)
        result = self.helper('backup_configured_database', backup=parent / 'backup', check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.backup.exists())


class ConfiguredLocalDatabaseHelpers(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='af-configured-local-')
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.backup = self.root / 'backup'
        self.database = self.root / 'application.db'
        self.bin = self.root / 'bin'
        self.bin.mkdir()
        self.environment = {**os.environ, 'AF_TEST_PASSWORD': PASSWORD, 'AF_TEST_ROOT': str(self.root),
                            'PATH': str(self.bin) + os.pathsep + os.environ['PATH']}

    def helper(self, operation, backend, *, check=True):
        program = HELPERS + '''
print_error() { printf '%s\\n' "$*" >&2; }
print_warn() { printf '%s\\n' "$*" >&2; }
LOGFILE="$2/application.log"
"$1" "$2/backup" "$3" configured_app db.example:5432 af_app "$AF_TEST_PASSWORD" "$2/application.db"
'''
        script_path = self.root / 'helper.sh'
        script_path.write_text(program, encoding='utf-8')
        result = subprocess.run(['bash', '-eu', str(script_path), operation, str(self.root), backend],
                                env=self.environment, capture_output=True, text=True, timeout=20)
        if check:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result


    def test_sqlite_restores_real_database_and_removes_migration_only_sidecars(self):
        for backend in ('sqlite', 'sqlite3'):
            with self.subTest(backend=backend):
                if self.backup.exists():
                    shutil.rmtree(self.backup)
                with contextlib.closing(sqlite3.connect(self.database)) as database, database:
                    database.execute('CREATE TABLE IF NOT EXISTS retained(value text)')
                    database.execute('DELETE FROM retained')
                    database.execute("INSERT INTO retained VALUES ('before')")
                self.helper('backup_configured_database', backend)
                with contextlib.closing(sqlite3.connect(self.database)) as database, database:
                    database.execute("UPDATE retained SET value='after'")
                    database.execute('CREATE TABLE migration_only(value integer)')
                for suffix in ('-wal', '-shm'):
                    Path(str(self.database) + suffix).write_text('new sidecar')
                self.helper('restore_configured_database', backend)
                for suffix in ('-wal', '-shm'):
                    self.assertFalse(Path(str(self.database) + suffix).exists())
                with contextlib.closing(sqlite3.connect(self.database)) as database:
                    self.assertEqual(database.execute('SELECT value FROM retained').fetchone()[0], 'before')
                    self.assertIsNone(database.execute("SELECT name FROM sqlite_master WHERE name='migration_only'").fetchone())


if __name__ == '__main__':
    unittest.main()
