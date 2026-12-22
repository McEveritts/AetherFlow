"""Isolated lifecycle, security, checksum, PostgreSQL migration rollback, and purge tests for Miniflux."""

import base64
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from test_marketplace_catalog_lifecycle_matrix import InstallerFixture


class MinifluxFixture(InstallerFixture):
    """InstallerFixture extended with stateful PostgreSQL, GitHub release/checksum, and Miniflux CLI mocks."""

    def __init__(self):
        super().__init__("miniflux")
        self.pg_state_file = self.root / "pg-state.json"
        self.seed_log_file = self.root / "admin-seed-observed.json"
        self.release_dir = self.root / "releases"
        self.release_dir.mkdir(exist_ok=True)
        self._init_pg_state()
        self._install_miniflux_shims()
        for rel in ("opt/AetherFlow/packages/common.sh", "packages/common.sh"):
            p = self.root / rel
            if p.is_file():
                text = p.read_text(encoding="utf-8")
                text = text.replace(
                    "MASTER_USER=admin\nMASTER_PASS=bootstrap-password\n",
                    'MASTER_USER="${AF_TEST_MASTER_USER-admin}"\nMASTER_PASS="${AF_TEST_MASTER_PASS-bootstrap-password}"\n',
                )
                # Let a test make the rollback of one path fail (AF_TEST_FAIL_RESTORE_PATH).
                restore_fn = "safe_restore_path_from_backup() {"
                if restore_fn not in text:
                    raise AssertionError(f"{restore_fn!r} not found in {p}")
                text = text.replace(
                    restore_fn,
                    restore_fn
                    + ' if [[ -n "${AF_TEST_FAIL_RESTORE_PATH:-}" && "$2" == "$AF_TEST_FAIL_RESTORE_PATH" ]];'
                    + ' then echo "injected-restore-failure $2" >&2; return 1; fi;',
                    1,
                )
                p.write_text(text, encoding="utf-8")
        self.publish_release("2.3.5")
        self.publish_release("2.3.6")

    def prepare_release(self):
        # Miniflux downloads raw binaries via publish_release(); create minimal stubs expected by InstallerFixture.run().
        for stub in ("release.tar.gz", "influxdb2.tar.gz"):
            (self.root / stub).write_bytes(b"stub\n")

    def _init_pg_state(self):
        state = {
            "databases": {
                "unrelated_db": {
                    "owner": "unrelated_role",
                    "data": "unrelated-app-data-v1",
                },
            },
            "roles": {
                "unrelated_role": {"password": "unrelated-secret-password"},
            },
            "dropped_databases": [],
            "dropped_roles": [],
            "drop_sql_log": [],
            "create_db_sql_log": [],
            "create_role_sql_log": [],
            "restored_databases": [],
            "dumped_databases": [],
            "dump_invocations": [],
            "restore_invocations": [],
            "psql_ports": [],
            "migrated_databases": [],
            "user_check_invocations": [],
            "superuser_users_queries": 0,
            "pg_stops": 0,
        }
        self.pg_state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")

    def pg_state(self):
        return json.loads(self.pg_state_file.read_text(encoding="utf-8"))

    def set_pg_state(self, state):
        self.pg_state_file.write_text(json.dumps(state, indent=2), encoding="utf-8")

    def publish_release(
        self,
        version: str,
        *,
        include_digest: bool = True,
        corrupt_digest: bool = False,
        include_sha256_file: bool = True,
        corrupt_sha256_file: bool = False,
        arch: str = "amd64",
        extra_release_fields: dict | None = None,
        pad_bytes: int = 0,
        asset_download_url: str | None = None,
        sidecar_download_url: str | None = None,
    ):
        asset_name = f"miniflux-linux-{arch}"
        binary_content = (
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, signal, sys\n"
            f"VERSION = {version!r}\n"
            f"ARCH = {arch!r}\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['miniflux-bin', VERSION, ARCH, *args]) + '\\n')\n"
            "if '-version' in args or '-v' in args:\n"
            "    print(VERSION)\n"
            "    sys.exit(0)\n"
            "cfg = {}\n"
            "cfg_path = None\n"
            "if '-c' in args:\n"
            "    cfg_path = pathlib.Path(args[args.index('-c') + 1])\n"
            "    for raw_line in cfg_path.read_text(encoding='utf-8').split('\\n'):\n"
            "        line = raw_line[:-1] if raw_line.endswith('\\r') else raw_line\n"
            "        s = line.strip(' \\t')\n"
            "        if s and not s.startswith('#') and '=' in s:\n"
            "            k, v = s.split('=', 1)\n"
            "            cfg[k.strip(' \\t')] = v.strip(' \\t')\n"
            "dsn = cfg.get('DATABASE_URL', '')\n"
            "dbname = 'miniflux'\n"
            "if '://' in dsn:\n"
            "    import urllib.parse\n"
            "    dbname = urllib.parse.urlsplit(dsn).path.lstrip('/') or 'miniflux'\n"
            "elif 'dbname=' in dsn:\n"
            "    import re\n"
            "    m_dbn = re.search(r\"(?:^|\\s)dbname=(?:'([^']*)'|(\\S+))\", dsn)\n"
            "    if m_dbn:\n"
            "        dbname = m_dbn.group(1) if m_dbn.group(1) is not None else m_dbn.group(2)\n"
            "state_file = root / 'pg-state.json'\n"
            "state = json.loads(state_file.read_text(encoding='utf-8'))\n"
            "if '-migrate' in args:\n"
            "    if dbname not in state['databases']:\n"
            "        sys.stderr.write(f'database {dbname} does not exist\\n')\n"
            "        sys.exit(1)\n"
            "    state['migrated_databases'].append({'db': dbname, 'version': VERSION})\n"
            "    if os.environ.get('AF_FIXTURE_FAILURE') == 'migration':\n"
            "        state['databases'][dbname]['data'] = f'corrupted-migration-{VERSION}'\n"
            "        state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "        sys.stderr.write('simulated migration failure\\n')\n"
            "        sys.exit(75)\n"
            "    state['databases'][dbname]['data'] = f'schema-{VERSION}'\n"
            "    mig_schema = os.environ.get('AF_TEST_MIGRATE_SCHEMA', '')\n"
            "    if mig_schema:\n"
            "        state['databases'][dbname].setdefault('schemas', {})[mig_schema] = {'users_table_exists': True, 'users': 0}\n"
            "    state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "if '-run-cleanup-tasks' in args:\n"
            "    if cfg_path is not None:\n"
            "        (root / 'seed-path-seen.txt').write_text(str(cfg_path), encoding='utf-8')\n"
            "    failure_mode = os.environ.get('AF_FIXTURE_FAILURE', '')\n"
            "    if failure_mode == 'admin-seed':\n"
            "        sys.stderr.write('simulated admin seed failure\\n')\n"
            "        sys.exit(1)\n"
            "    if failure_mode in ('admin-seed-sigterm', 'admin-seed-sigint', 'admin-seed-sighup', 'admin-seed-sigkill'):\n"
            "        target_pid = int(os.environ['AF_TEST_INSTALLER_PID'])\n"
            "        sig_map = {\n"
            "            'admin-seed-sigterm': (signal.SIGTERM, 143),\n"
            "            'admin-seed-sigint': (signal.SIGINT, 130),\n"
            "            'admin-seed-sighup': (signal.SIGHUP, 129),\n"
            "            'admin-seed-sigkill': (signal.SIGKILL, 137),\n"
            "        }\n"
            "        sig, code = sig_map[failure_mode]\n"
            "        os.kill(target_pid, sig)\n"
            "        sys.exit(code)\n"
            "    if cfg.get('CREATE_ADMIN') == '1':\n"
            "        if dbname in state['databases']:\n"
            "            state['databases'][dbname]['users'] = state['databases'][dbname].get('users', 0) + 1\n"
            "            state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "        (root / 'admin-seed-observed.json').write_text(json.dumps({\n"
            "            'username': cfg.get('ADMIN_USERNAME', ''),\n"
            "            'password_len': len(cfg.get('ADMIN_PASSWORD', '')),\n"
            "            'has_database_url': bool(dsn),\n"
            "            'version': VERSION,\n"
            "            'seed_path': str(cfg_path) if cfg_path else '',\n"
            "        }), encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "print(VERSION)\n"
        ).encode("utf-8")

        ver_dir = self.release_dir / version
        ver_dir.mkdir(parents=True, exist_ok=True)
        (ver_dir / asset_name).write_bytes(binary_content)
        real_sha = hashlib.sha256(binary_content).hexdigest()

        asset_entry = {
            "name": asset_name,
            "browser_download_url": asset_download_url or f"https://github.com/miniflux/v2/releases/download/{version}/{asset_name}",
        }
        if include_digest:
            asset_entry["digest"] = "sha256:" + ("0" * 64 if corrupt_digest else real_sha)

        assets = [asset_entry]
        if include_sha256_file:
            sidecar_sha = "f" * 64 if corrupt_sha256_file else real_sha
            (ver_dir / f"{asset_name}.sha256").write_text(
                f"{sidecar_sha}  {asset_name}\n",
                encoding="utf-8",
            )
            assets.append({
                "name": f"{asset_name}.sha256",
                "browser_download_url": sidecar_download_url or f"https://github.com/miniflux/v2/releases/download/{version}/{asset_name}.sha256",
            })
        else:
            (ver_dir / f"{asset_name}.sha256").unlink(missing_ok=True)

        release_meta = {
            "tag_name": version,
            "name": f"Miniflux {version}",
            "assets": assets,
        }
        if extra_release_fields:
            release_meta.update(extra_release_fields)
        if pad_bytes > 0:
            release_meta["release_notes_padding"] = "x" * pad_bytes
        (ver_dir / "release.json").write_text(json.dumps(release_meta, indent=2), encoding="utf-8")
        return real_sha

    def _install_shim(self, name: str, script: str):
        path = self.commands / name
        path.write_text(script, encoding="utf-8")
        path.chmod(0o755)
        for directory in (self.root / "usr/bin", self.root / "usr/sbin"):
            shutil.copyfile(path, directory / name)
            (directory / name).chmod(0o755)

    def _install_miniflux_shims(self):
        # Preserve original host-command for fallback delegation.
        orig_dir = self.root / "orig-bin"
        orig_dir.mkdir(exist_ok=True)
        for name in ("curl", "systemctl", "dpkg", "dpkg-query", "apt-get", "runuser", "psql", "pg_dump"):
            shutil.copyfile(self.root / "host-command", orig_dir / name)
            (orig_dir / name).chmod(0o755)

        # Fast sleep shim so negative readiness/PG retry tests complete deterministically in milliseconds.
        self._install_shim(
            "sleep",
            "#!/usr/bin/env python3\n"
            "import os, sys, time\n"
            "delay = float(os.environ.get('AF_TEST_SLEEP_SECONDS', '0.005'))\n"
            "if delay > 0:\n"
            "    time.sleep(delay)\n"
            "sys.exit(0)\n",
        )

        # dpkg shim with AF_TEST_ARCH override.
        self._install_shim(
            "dpkg",
            "#!/usr/bin/env python3\n"
            "import os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "if '--print-architecture' in args:\n"
            "    print(os.environ.get('AF_TEST_ARCH', 'amd64'))\n"
            "    sys.exit(0)\n"
            "os.execv(str(root / 'orig-bin/dpkg'), ['dpkg', *args])\n",
        )

        # dpkg-query shim tracking postgresql installed status.
        self._install_shim(
            "dpkg-query",
            "#!/usr/bin/env python3\n"
            "import os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "pkg = args[-1] if args else ''\n"
            "if pkg == 'postgresql':\n"
            "    if os.environ.get('AF_TEST_PG_ALREADY_INSTALLED') == '1' or (root / 'pg-installed').exists():\n"
            "        print('install ok installed')\n"
            "        sys.exit(0)\n"
            "    sys.exit(1)\n"
            "if pkg == 'postgresql-[0-9]*':\n"
            "    ver_pkg = os.environ.get('AF_TEST_PG_VERSIONED_PKG', '')\n"
            "    if ver_pkg:\n"
            "        print(f'install ok installed\\t{ver_pkg}')\n"
            "        sys.exit(0)\n"
            "    sys.exit(1)\n"
            "os.execv(str(root / 'orig-bin/dpkg-query'), ['dpkg-query', *args])\n",
        )

        # pg_lsclusters shim matching fixture PostgreSQL installed state so host /usr/bin/pg_lsclusters never leaks.
        self._install_shim(
            "pg_lsclusters",
            "#!/usr/bin/env python3\n"
            "import os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "if os.environ.get('AF_TEST_PG_ALREADY_INSTALLED') == '1' or (root / 'pg-installed').exists():\n"
            "    port = os.environ.get('AF_TEST_PG_PORT', '5432')\n"
            "    status = 'down' if os.environ.get('AF_TEST_PG_DOWN') == '1' else 'online'\n"
            "    if '-h' not in sys.argv[1:] and '--no-header' not in sys.argv[1:]:\n"
            "        print('Ver Cluster Port Status Owner Data directory Log file')\n"
            "    print(f'16 main {port} {status} postgres {root}/var/lib/postgresql/16/main {root}/var/log/postgresql/postgresql-16-main.log')\n"
            "sys.exit(0)\n",
        )

        # apt-get shim recording packages and tracking postgresql install.
        self._install_shim(
            "apt-get",
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['apt-get', *args]) + '\\n')\n"
            "if 'install' in args and 'postgresql' in args:\n"
            "    (root / 'pg-installed').write_text('1\\n')\n"
            "sys.exit(0)\n",
        )

        # systemctl shim tracking postgresql.service stops/starts separately from af-miniflux.
        self._install_shim(
            "systemctl",
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "op = args[0] if args else ''\n"
            "if op in ('stop', 'restart') and any('postgresql' in a for a in args[1:]):\n"
            "    state_file = root / 'pg-state.json'\n"
            "    if state_file.exists():\n"
            "        st = json.loads(state_file.read_text(encoding='utf-8'))\n"
            "        st['pg_stops'] = st.get('pg_stops', 0) + 1\n"
            "        state_file.write_text(json.dumps(st, indent=2), encoding='utf-8')\n"
            "if op == 'enable' and any('postgresql' in a for a in args[1:]) and os.environ.get('AF_TEST_PG_ENABLE_FAIL') == '1':\n"
            "    sys.stderr.write('simulated postgresql enable --now failure\\n')\n"
            "    sys.exit(1)\n"
            "if op == 'restart' and any('af-miniflux' in a for a in args[1:]) and os.environ.get('AF_TEST_SERVICE_RESTART_FAIL') == '1':\n"
            "    sys.stderr.write('simulated af-miniflux restart failure\\n')\n"
            "    sys.exit(1)\n"
            "if op == 'daemon-reload' and os.environ.get('AF_TEST_DAEMON_RELOAD_FAIL') == '1' and not (root / 'opt/miniflux').exists():\n"
            "    sys.stderr.write('simulated systemctl daemon-reload failure\\n')\n"
            "    sys.exit(1)\n"
            "if op == 'start' and any('postgresql' in a for a in args[1:]) and os.environ.get('AF_TEST_PG_DOWN') == '1':\n"
            "    sys.exit(1)\n"
            "if op == 'is-active' and any('postgresql' in a for a in args[1:]) and os.environ.get('AF_TEST_PG_DOWN') == '1':\n"
            "    sys.exit(3)\n"
            "os.execv(str(root / 'orig-bin/systemctl'), ['systemctl', *args])\n",
        )

        # mountpoint shim supporting simulated mountpoint refusals for safe_rm_rf retry tests.
        self._install_shim(
            "mountpoint",
            "#!/usr/bin/env python3\n"
            "import os, sys\n"
            "target = next((a for a in reversed(sys.argv[1:]) if not a.startswith('-')), '')\n"
            "blocked = os.environ.get('AF_TEST_MOUNTPOINT_PATH', '')\n"
            "if blocked and target.rstrip('/') == blocked.rstrip('/'):\n"
            "    sys.exit(0)\n"
            "sys.exit(1)\n",
        )

        # openssl shim delegating to real openssl unless AF_TEST_OPENSSL_RAND_FAIL=1.
        real_openssl = shutil.which("openssl", path="/usr/bin:/bin") or "/usr/bin/openssl"
        self._install_shim(
            "openssl",
            "#!/usr/bin/env python3\n"
            "import os, sys\n"
            f"REAL_OPENSSL = {real_openssl!r}\n"
            "if len(sys.argv) >= 2 and sys.argv[1] == 'rand' and os.environ.get('AF_TEST_OPENSSL_RAND_FAIL') == '1':\n"
            "    sys.stderr.write('simulated openssl rand failure\\n')\n"
            "    sys.exit(1)\n"
            "os.execv(REAL_OPENSSL, ['openssl', *sys.argv[1:]])\n",
        )

        # curl shim serving Miniflux GitHub releases, raw binaries, .sha256 sidecars, and root-level /readiness.
        self._install_shim(
            "curl",
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['curl', *args]) + '\\n')\n"
            "url = next((a for a in args if a.startswith('http://') or a.startswith('https://')), '')\n"
            "target = None\n"
            "for opt in ('-o', '--output'):\n"
            "    if opt in args:\n"
            "        target = args[args.index(opt) + 1]\n"
            "failure = os.environ.get('AF_FIXTURE_FAILURE', '')\n"
            "latest_ver = os.environ.get('AF_TEST_LATEST_VERSION', '2.3.5')\n"
            "if url.startswith('http://127.0.0.1:') or url.startswith('http://[::1]:'):\n"
            "    if url.endswith('/readiness'):\n"
            "        with (root / 'readiness-probes.jsonl').open('a') as pf:\n"
            "            pf.write(json.dumps({'url': url, 'failure': failure}) + '\\n')\n"
            "    if failure == 'readiness':\n"
            "        sys.exit(22)\n"
            "    if url.endswith('/readiness'):\n"
            "        lock_existed = (root / 'install/.miniflux.lock').exists()\n"
            "        (root / 'readiness-probe.json').write_text(json.dumps({'url': url, 'lock_existed_before_ready': lock_existed}), encoding='utf-8')\n"
            "        print('OK')\n"
            "        sys.exit(0)\n"
            "    sys.exit(22)\n"
            "if url == 'https://api.github.com/repos/miniflux/v2/releases/latest':\n"
            "    meta = root / 'releases' / latest_ver / 'release.json'\n"
            "    if not meta.is_file():\n"
            "        sys.exit(22)\n"
            "    sys.stdout.write(meta.read_text(encoding='utf-8'))\n"
            "    sys.exit(0)\n"
            "prefix_tag = 'https://api.github.com/repos/miniflux/v2/releases/tags/'\n"
            "if url.startswith(prefix_tag):\n"
            "    tag = url[len(prefix_tag):]\n"
            "    meta = root / 'releases' / tag / 'release.json'\n"
            "    if not meta.is_file():\n"
            "        sys.exit(22)\n"
            "    sys.stdout.write(meta.read_text(encoding='utf-8'))\n"
            "    sys.exit(0)\n"
            "prefix_dl = 'https://github.com/miniflux/v2/releases/download/'\n"
            "if url.startswith(prefix_dl):\n"
            "    rel = url[len(prefix_dl):]\n"
            "    parts = rel.split('/', 1)\n"
            "    if len(parts) != 2:\n"
            "        sys.exit(22)\n"
            "    ver, asset = parts\n"
            "    src = root / 'releases' / ver / asset\n"
            "    if not src.is_file():\n"
            "        sys.exit(22)\n"
            "    payload = src.read_bytes()\n"
            "    if target and target != '/dev/null':\n"
            "        pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)\n"
            "        pathlib.Path(target).write_bytes(payload)\n"
            "    else:\n"
            "        sys.stdout.buffer.write(payload)\n"
            "    sys.exit(0)\n"
            "os.execv(str(root / 'orig-bin/curl'), ['curl', *args])\n",
        )

        # pg_dump shim backing up only the requested database's state and checking port / PGSSLMODE.
        self._install_shim(
            "pg_dump",
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['pg_dump', *args]) + '\\n')\n"
            "if os.environ.get('AF_FIXTURE_FAILURE') == 'db-backup':\n"
            "    sys.stderr.write('simulated pg_dump failure\\n')\n"
            "    sys.exit(1)\n"
            "port = ''\n"
            "for i, a in enumerate(args):\n"
            "    if a.startswith('--port='):\n"
            "        port = a.split('=', 1)[1]\n"
            "    elif a == '-p' and i + 1 < len(args):\n"
            "        port = args[i + 1]\n"
            "expected_port = os.environ.get('AF_TEST_PG_PORT', '5432')\n"
            "if port and port != expected_port:\n"
            "    sys.stderr.write(f'pg_dump: wrong port {port} != {expected_port}\\n')\n"
            "    sys.exit(1)\n"
            "dbname = next((a for a in reversed(args) if not a.startswith('-')), '')\n"
            "state_file = root / 'pg-state.json'\n"
            "state = json.loads(state_file.read_text(encoding='utf-8'))\n"
            "if dbname not in state['databases']:\n"
            "    sys.stderr.write(f'pg_dump: database {dbname} does not exist\\n')\n"
            "    sys.exit(1)\n"
            "state['dumped_databases'].append(dbname)\n"
            "state['dump_invocations'].append({'db': dbname, 'port': port, 'sslmode': os.environ.get('PGSSLMODE', ''), 'pgpassword': os.environ.get('PGPASSWORD', '')})\n"
            "state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "snapshot = {'database': dbname, 'data': state['databases'][dbname]['data']}\n"
            "print('-- AF_MOCK_PG_DUMP:' + json.dumps(snapshot))\n",
        )

        # psql shim supporting backup_configured_database preflight + restore_configured_database single-tx restore.
        self._install_shim(
            "psql",
            "#!/usr/bin/env python3\n"
            "import hashlib, json, os, pathlib, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "args = sys.argv[1:]\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['psql', *args]) + '\\n')\n"
            "dbname = ''\n"
            "port = ''\n"
            "host = ''\n"
            "username = ''\n"
            "files = []\n"
            "commands = []\n"
            "for i, a in enumerate(args):\n"
            "    if a.startswith('--dbname='):\n"
            "        dbname = a.split('=', 1)[1]\n"
            "    elif a == '-d' and i + 1 < len(args):\n"
            "        dbname = args[i + 1]\n"
            "    elif a.startswith('--port='):\n"
            "        port = a.split('=', 1)[1]\n"
            "    elif a == '-p' and i + 1 < len(args):\n"
            "        port = args[i + 1]\n"
            "    elif a.startswith('--host='):\n"
            "        host = a.split('=', 1)[1]\n"
            "    elif a == '-h' and i + 1 < len(args):\n"
            "        host = args[i + 1]\n"
            "    elif a.startswith('--username='):\n"
            "        username = a.split('=', 1)[1]\n"
            "    elif a == '-U' and i + 1 < len(args):\n"
            "        username = args[i + 1]\n"
            "    elif a.startswith('--file='):\n"
            "        files.append(a.split('=', 1)[1])\n"
            "    elif a.startswith('--command='):\n"
            "        commands.append(a.split('=', 1)[1])\n"
            "    elif a == '-c' and i + 1 < len(args):\n"
            "        commands.append(args[i + 1])\n"
            "expected_port = os.environ.get('AF_TEST_PG_PORT', '5432')\n"
            "if port and port != expected_port:\n"
            "    sys.stderr.write(f'psql: wrong port {port} != {expected_port}\\n')\n"
            "    sys.exit(1)\n"
            "stdin_sql = sys.stdin.read() if '--file=-' in args else ''\n"
            "if 'FROM public.users' in stdin_sql or any('FROM public.users' in c or 'FROM users' in c for c in commands):\n"
            "    state_file = root / 'pg-state.json'\n"
            "    state = json.loads(state_file.read_text(encoding='utf-8'))\n"
            "    state.setdefault('user_check_invocations', []).append({\n"
            "        'host': host,\n"
            "        'port': port,\n"
            "        'username': username,\n"
            "        'dbname': dbname,\n"
            "        'sslmode': os.environ.get('PGSSLMODE', ''),\n"
            "        'pgconnect_timeout': os.environ.get('PGCONNECT_TIMEOUT', ''),\n"
            "        'has_no_password': '--no-password' in args,\n"
            "        'has_pgpassword': bool(os.environ.get('PGPASSWORD', '')),\n"
            "        'pgpassword_sha256': hashlib.sha256(os.environ.get('PGPASSWORD', '').encode('utf-8')).hexdigest(),\n"
            "        'sql': stdin_sql or '\\n'.join(commands),\n"
            "        'args': args,\n"
            "    })\n"
            "    state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "    if dbname not in state['databases']:\n"
            "        sys.stderr.write(f'psql: database {dbname} does not exist\\n')\n"
            "        sys.exit(1)\n"
            "    if '--file=-' in args:\n"
            "        reg_pos = stdin_sql.find(\"to_regclass('users')\")\n"
            "        set_pos = stdin_sql.find('SET search_path = pg_catalog;')\n"
            "        if reg_pos == -1 or set_pos == -1 or reg_pos > set_pos:\n"
            "            sys.stderr.write(\"psql: zero-user check must resolve to_regclass('users') before SET search_path = pg_catalog\\n\")\n"
            "            sys.exit(98)\n"
            "        if 'current_schemas(false)' not in stdin_sql:\n"
            "            sys.stderr.write('psql: zero-user check must inspect current_schemas(false)\\n')\n"
            "            sys.exit(98)\n"
            "    db_entry = state['databases'][dbname]\n"
            "    search_path = db_entry.get('search_path', [username or 'miniflux', 'public'])\n"
            "    schemas = db_entry.get('schemas')\n"
            "    if schemas is None:\n"
            "        schemas = {\n"
            "            'public': {\n"
            "                'users_table_exists': db_entry.get('users_table_exists', True),\n"
            "                'users': db_entry.get('users', 1),\n"
            "            }\n"
            "        }\n"
            "    resolved_schema = ''\n"
            "    for schema_name in search_path:\n"
            "        if schemas.get(schema_name, {}).get('users_table_exists', False):\n"
            "            resolved_schema = schema_name\n"
            "            break\n"
            "    has_public_users = schemas.get('public', {}).get('users_table_exists', False)\n"
            "    non_public_without_public = (not has_public_users) and any(\n"
            "        s != 'public' and schemas.get(s, {}).get('users_table_exists', False)\n"
            "        for s in search_path\n"
            "    )\n"
            "    if resolved_schema and resolved_schema != 'public':\n"
            "        print(f'non_public_schema:{resolved_schema}')\n"
            "    elif non_public_without_public:\n"
            "        print('non_public_schema:search_path')\n"
            "    elif resolved_schema == 'public' and schemas['public'].get('users', 0) > 0:\n"
            "        print('1')\n"
            "    sys.exit(0)\n"
            "if '--file=-' in args:\n"
            "    print('-- mock psql metadata for ' + dbname)\n"
            "    sys.exit(0)\n"
            "if '--single-transaction' in args:\n"
            "    if 'ROLLBACK' in commands:\n"
            "        sys.exit(0)\n"
            "    if os.environ.get('AF_FIXTURE_FAILURE') == 'db-restore' or os.environ.get('AF_TEST_DB_RESTORE_FAIL') == '1':\n"
            "        sys.stderr.write('simulated single-transaction restore failure\\n')\n"
            "        sys.exit(1)\n"
            "    state_file = root / 'pg-state.json'\n"
            "    state = json.loads(state_file.read_text(encoding='utf-8'))\n"
            "    for fpath in files:\n"
            "        if fpath == '-':\n"
            "            continue\n"
            "        text = pathlib.Path(fpath).read_text(encoding='utf-8')\n"
            "        for line in text.splitlines():\n"
            "            if line.startswith('-- AF_MOCK_PG_DUMP:'):\n"
            "                snap = json.loads(line.split('-- AF_MOCK_PG_DUMP:', 1)[1])\n"
            "                target_db = snap['database']\n"
            "                if target_db != dbname:\n"
            "                    sys.stderr.write('database mismatch in restore\\n')\n"
            "                    sys.exit(1)\n"
            "                state['databases'][target_db]['data'] = snap['data']\n"
            "                state['restored_databases'].append(target_db)\n"
            "                state['restore_invocations'].append({'db': target_db, 'port': port, 'sslmode': os.environ.get('PGSSLMODE', ''), 'pgpassword': os.environ.get('PGPASSWORD', '')})\n"
            "    state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "sys.exit(0)\n",
        )

        # runuser shim enforcing non-root reachability for user=miniflux and realistic PostgreSQL behavior for user=postgres.
        self._install_shim(
            "runuser",
            "#!/usr/bin/env python3\n"
            "import json, os, pathlib, re, stat, subprocess, sys\n"
            "root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])\n"
            "scratch_root = pathlib.Path(os.environ.get('AF_JOB_SCRATCH_ROOT', str(root / 'tmp/aetherflow-scratch')))\n"
            "args = sys.argv[1:]\n"
            "with (root / 'commands.jsonl').open('a') as f:\n"
            "    f.write(json.dumps(['runuser', *args]) + '\\n')\n"
            "user = ''\n"
            "if '-u' in args:\n"
            "    user = args[args.index('-u') + 1]\n"
            "inner = args[args.index('--') + 1:] if '--' in args else []\n"
            "if inner and inner[0] == 'env':\n"
            "    inner = inner[1:]\n"
            "    while inner and (inner[0].startswith('-') or '=' in inner[0]):\n"
            "        inner = inner[1:]\n"
            "def check_service_path_reachable(target_path, *, need_exec=False, group_dir_names=('miniflux',)):\n"
            "    p = pathlib.Path(target_path)\n"
            "    if p.is_relative_to(scratch_root):\n"
            "        sys.stderr.write(f'runuser(miniflux): refusing path under 0700 scratch root: {p}\\n')\n"
            "        sys.exit(126)\n"
            "    if not p.exists():\n"
            "        sys.stderr.write(f'runuser(miniflux): path does not exist: {p}\\n')\n"
            "        sys.exit(127)\n"
            "    # Check intermediate directories inside fixture root are traversable by non-root service user\n"
            "    cur = p.parent\n"
            "    while cur != root and cur.is_relative_to(root):\n"
            "        mode = stat.S_IMODE(cur.stat().st_mode)\n"
            "        if cur.name in group_dir_names or cur.name.startswith('miniflux-seed.'):\n"
            "            if not (mode & 0o010 or mode & 0o001):\n"
            "                sys.stderr.write(f'runuser(miniflux): directory not group/other traversable: {cur} ({oct(mode)})\\n')\n"
            "                sys.exit(126)\n"
            "        else:\n"
            "            if not (mode & 0o001):\n"
            "                sys.stderr.write(f'runuser(miniflux): directory not traversable by non-root: {cur} ({oct(mode)})\\n')\n"
            "                sys.exit(126)\n"
            "        cur = cur.parent\n"
            "    fmode = stat.S_IMODE(p.stat().st_mode)\n"
            "    if need_exec:\n"
            "        if (fmode & 0o005) != 0o005:\n"
            "            sys.stderr.write(f'runuser(miniflux): binary not executable by non-root: {p} ({oct(fmode)})\\n')\n"
            "            sys.exit(126)\n"
            "    else:\n"
            "        if p.name.startswith('.af-admin-seed.'):\n"
            "            if not (fmode & 0o400):\n"
            "                sys.stderr.write(f'runuser(miniflux): seed config not readable: {p} ({oct(fmode)})\\n')\n"
            "                sys.exit(126)\n"
            "        elif not (fmode & 0o040 or fmode & 0o004):\n"
            "            sys.stderr.write(f'runuser(miniflux): config not readable by group/other: {p} ({oct(fmode)})\\n')\n"
            "            sys.exit(126)\n"
            "if user == 'miniflux' and inner:\n"
            "    check_service_path_reachable(inner[0], need_exec=True, group_dir_names=())\n"
            "    if '-c' in inner and inner.index('-c') + 1 < len(inner):\n"
            "        check_service_path_reachable(inner[inner.index('-c') + 1], need_exec=False, group_dir_names=('miniflux',))\n"
            "    child_env = os.environ.copy()\n"
            "    child_env['AF_TEST_INSTALLER_PID'] = str(os.getppid())\n"
            "    res = subprocess.run(inner, env=child_env)\n"
            "    sys.exit(res.returncode)\n"
            "if user == 'postgres' and inner and inner[0] == 'psql':\n"
            "    joined = ' '.join(inner)\n"
            "    stdin_sql = '' if '-c' in inner else sys.stdin.read()\n"
            "    state_file = root / 'pg-state.json'\n"
            "    state = json.loads(state_file.read_text(encoding='utf-8'))\n"
            "    expected_port = os.environ.get('AF_TEST_PG_PORT', '5432')\n"
            "    req_port = ''\n"
            "    for i, tok in enumerate(inner):\n"
            "        if tok == '-p' and i + 1 < len(inner):\n"
            "            req_port = inner[i + 1]\n"
            "        elif tok.startswith('--port='):\n"
            "            req_port = tok.split('=', 1)[1]\n"
            "    if req_port:\n"
            "        state['psql_ports'].append(req_port)\n"
            "        state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "        if req_port != expected_port:\n"
            "            sys.stderr.write(f'psql: connection failed on port {req_port} (expected {expected_port})\\n')\n"
            "            sys.exit(2)\n"
            "    if 'SELECT 1' in joined and 'FROM ' not in joined:\n"
            "        if os.environ.get('AF_TEST_PG_UNREACHABLE') == '1' or os.environ.get('AF_TEST_PG_DOWN') == '1':\n"
            "            sys.stderr.write('psql: server not accepting connections\\n')\n"
            "            sys.exit(2)\n"
            "        print('1')\n"
            "        sys.exit(0)\n"
            "    if 'SHOW port' in joined:\n"
            "        if os.environ.get('AF_TEST_PG_SHOW_PORT_FAIL') == '1':\n"
            "            sys.stderr.write('psql: SHOW port failed\\n')\n"
            "            sys.exit(2)\n"
            "        print(expected_port)\n"
            "        sys.exit(0)\n"
            "    if 'SHOW server_version_num' in joined:\n"
            "        print(os.environ.get('AF_TEST_PG_SERVER_VERSION_NUM', '170004'))\n"
            "        sys.exit(0)\n"
            "    if 'FROM pg_roles' in joined and \"rolname = 'miniflux'\" in joined:\n"
            "        if os.environ.get('AF_TEST_PG_ROLE_CHECK_FAIL') == '1':\n"
            "            sys.stderr.write('psql: role check connection error\\n')\n"
            "            sys.exit(2)\n"
            "        if 'miniflux' in state['roles']:\n"
            "            print('1')\n"
            "        sys.exit(0)\n"
            "    if 'FROM pg_database' in joined and \"datname = 'miniflux'\" in joined:\n"
            "        if os.environ.get('AF_TEST_PG_DB_CHECK_FAIL') == '1':\n"
            "            sys.stderr.write('psql: db check connection error\\n')\n"
            "            sys.exit(2)\n"
            "        if 'miniflux' in state['databases']:\n"
            "            print('1')\n"
            "        sys.exit(0)\n"
            "    if 'FROM users' in joined or 'FROM public.users' in joined or 'FROM users' in stdin_sql or 'FROM public.users' in stdin_sql:\n"
            "        state['superuser_users_queries'] = state.get('superuser_users_queries', 0) + 1\n"
            "        state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "        sys.stderr.write('runuser(postgres): superuser must never query app users table\\n')\n"
            "        sys.exit(99)\n"
            "    if 'SELECT COALESCE((SELECT r.rolname FROM pg_database d JOIN pg_roles r ON d.datdba = r.oid' in stdin_sql:\n"
            "        m_own = re.search(r\"d\\.datname = '([A-Za-z0-9_]+)'.*r\\.rolname = '([A-Za-z0-9_]+)'\", stdin_sql, re.S)\n"
            "        dname = m_own.group(1) if m_own else 'miniflux'\n"
            "        rname = m_own.group(2) if m_own else 'miniflux'\n"
            "        db_entry = state['databases'].get(dname)\n"
            "        owner = db_entry['owner'] if db_entry else ''\n"
            "        db_cnt = 1 if db_entry else 0\n"
            "        other_dbs = sum(1 for k, v in state['databases'].items() if k != dname and v.get('owner') == rname)\n"
            "        print(f'{owner}|{db_cnt}|{other_dbs}')\n"
            "        sys.exit(0)\n"
            "    if 'SELECT (SELECT count(*) FROM pg_database' in stdin_sql:\n"
            "        m_cnt = re.search(r\"datname = '([A-Za-z0-9_]+)'.*rolname = '([A-Za-z0-9_]+)'\", stdin_sql)\n"
            "        dname = m_cnt.group(1) if m_cnt else 'miniflux'\n"
            "        rname = m_cnt.group(2) if m_cnt else 'miniflux'\n"
            "        cnt = (1 if dname in state['databases'] else 0) + (1 if rname in state['roles'] else 0)\n"
            "        print(str(cnt))\n"
            "        sys.exit(0)\n"
            "    if 'FROM pg_catalog.pg_authid' in stdin_sql:\n"
            "        m_auth = re.search(r\"rolname = '([A-Za-z0-9_]+)' AND rolpassword = '([^']+)'\", stdin_sql)\n"
            "        state.setdefault('provenance_queries', []).append('role')\n"
            "        state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "        if m_auth and state['roles'].get(m_auth.group(1), {}).get('password') == m_auth.group(2):\n"
            "            print('1')\n"
            "        sys.exit(0)\n"
            "    if 'FROM pg_catalog.pg_database d JOIN pg_catalog.pg_roles r' in stdin_sql:\n"
            "        m_dbown = re.search(r\"d.datname = '([A-Za-z0-9_]+)' AND r.rolname = '([A-Za-z0-9_]+)'\", stdin_sql)\n"
            "        state.setdefault('provenance_queries', []).append('database')\n"
            "        state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "        if m_dbown and state['databases'].get(m_dbown.group(1), {}).get('owner') == m_dbown.group(2):\n"
            "            print('1')\n"
            "        sys.exit(0)\n"
            "    m_role = re.search(r\"CREATE ROLE ([A-Za-z0-9_]+) LOGIN PASSWORD '([^']+)'\", stdin_sql)\n"
            "    if m_role:\n"
            "        rname, rpass = m_role.group(1), m_role.group(2)\n"
            "        state.setdefault('create_role_sql_log', []).append(stdin_sql.strip())\n"
            "        state['owner_file_existed_before_create_role'] = (root / 'opt/AetherFlow/logs/miniflux_database_owner.json').is_file()\n"
            "        if os.environ.get('AF_TEST_PG_CREATE_ROLE_FAIL') == '1':\n"
            "            state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "            sys.stderr.write(f'ERROR: simulated role failure on: CREATE ROLE {rname} LOGIN PASSWORD {rpass!r}\\n')\n"
            "            sys.exit(1)\n"
            "        if os.environ.get('AF_TEST_PG_CREATE_ROLE_FOREIGN_RACE') == '1':\n"
            "            state['roles'][rname] = {'password': 'SCRAM-SHA-256$4096:foreign'}\n"
            "        if rname in state['roles']:\n"
            "            state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "            sys.stderr.write(f'ERROR: role \"{rname}\" already exists\\n')\n"
            "            sys.exit(1)\n"
            "        state['roles'][rname] = {'password': rpass}\n"
            "        if os.environ.get('AF_TEST_PG_CREATE_ROLE_COMMIT_THEN_FAIL') == '1':\n"
            "            state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "            sys.stderr.write('server closed the connection unexpectedly\\n')\n"
            "            sys.exit(2)\n"
            "    m_db = re.search(r\"CREATE DATABASE ([A-Za-z0-9_]+) OWNER ([A-Za-z0-9_]+)\", stdin_sql)\n"
            "    if m_db:\n"
            "        dname, owner = m_db.group(1), m_db.group(2)\n"
            "        state['create_db_sql_log'].append(stdin_sql.strip())\n"
            "        if os.environ.get('AF_TEST_PG_CREATE_DB_SIGKILL') == '1':\n"
            "            import signal\n"
            "            state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "            os.kill(os.getppid(), signal.SIGKILL)\n"
            "            sys.exit(137)\n"
            "        if os.environ.get('AF_TEST_PG_CREATE_DB_FAIL') == '1':\n"
            "            state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "            sys.stderr.write('ERROR: simulated CREATE DATABASE failure\\n')\n"
            "            sys.exit(1)\n"
            "        if dname in state['databases']:\n"
            "            sys.stderr.write(f'ERROR: database \"{dname}\" already exists\\n')\n"
            "            sys.exit(1)\n"
            "        state['databases'][dname] = {'owner': owner, 'data': 'fresh-empty', 'users': 0}\n"
            "        if os.environ.get('AF_TEST_PG_CREATE_DB_COMMIT_THEN_FAIL') == '1':\n"
            "            state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "            sys.stderr.write('server closed the connection unexpectedly\\n')\n"
            "            sys.exit(2)\n"
            "    if 'ALTER SCHEMA public OWNER TO miniflux' in stdin_sql:\n"
            "        if os.environ.get('AF_TEST_PG_ALTER_SCHEMA_FAIL') == '1':\n"
            "            sys.stderr.write('ERROR: simulated ALTER SCHEMA failure\\n')\n"
            "            sys.exit(1)\n"
            "    m_drop_db = re.search(r'DROP DATABASE IF EXISTS ([A-Za-z0-9_]+)( WITH \\(FORCE\\))?;', stdin_sql)\n"
            "    if m_drop_db:\n"
            "        dname = m_drop_db.group(1)\n"
            "        state['drop_sql_log'].append(stdin_sql.strip())\n"
            "        if os.environ.get('AF_TEST_PG_DROP_FAIL') == '1':\n"
            "            sys.stderr.write('ERROR: simulated drop database failure\\n')\n"
            "            sys.exit(2)\n"
            "        if dname in state['databases']:\n"
            "            del state['databases'][dname]\n"
            "        state['dropped_databases'].append(dname)\n"
            "    m_drop_role = re.search(r'DROP ROLE IF EXISTS ([A-Za-z0-9_]+);', stdin_sql)\n"
            "    if m_drop_role:\n"
            "        rname = m_drop_role.group(1)\n"
            "        if os.environ.get('AF_TEST_PG_DROP_FAIL') == '1':\n"
            "            sys.stderr.write('ERROR: simulated drop role failure\\n')\n"
            "            sys.exit(2)\n"
            "        if rname in state['roles']:\n"
            "            del state['roles'][rname]\n"
            "        state['dropped_roles'].append(rname)\n"
            "    state_file.write_text(json.dumps(state, indent=2), encoding='utf-8')\n"
            "    sys.exit(0)\n"
            "sys.exit(0)\n",
        )

    def commands_log(self):
        path = self.root / "commands.jsonl"
        if not path.is_file():
            return []
        return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]

    def run_install(self, *, port=None, action="install", **env):
        return self.run(action=action, port=port, **env)

    def run_remove(self, *, delete_data=False, **env):
        return self.run(action="remove", DELETE_DATA="true" if delete_data else "false", **env)


class TestMinifluxInstaller(unittest.TestCase):
    def test_fresh_install_config_unit_lock_and_admin_seeding(self):
        with MinifluxFixture() as fx:
            # Remove pre-created fixture logs dir so we prove the installer creates /opt/AetherFlow/logs with 0700.
            shutil.rmtree(fx.root / "opt/AetherFlow/logs", ignore_errors=True)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            # Progress milestones 0..100
            self.assertIn("[PROGRESS:10]", res.stdout)
            self.assertIn("[PROGRESS:100]", res.stdout)

            # Directory & binary permissions (non-root service user reachable; log/provenance dir 0700)
            app_dir = fx.root / "opt/miniflux"
            self.assertEqual(stat.S_IMODE(app_dir.stat().st_mode), 0o755)
            binary = app_dir / "miniflux"
            self.assertTrue(binary.is_file())
            self.assertEqual(stat.S_IMODE(binary.stat().st_mode), 0o755)
            self.assertEqual((app_dir / ".af-version").read_text().strip(), "2.3.5")
            logs_dir = fx.root / "opt/AetherFlow/logs"
            self.assertEqual(stat.S_IMODE(logs_dir.stat().st_mode), 0o700)

            # Lock written only AFTER root-level /readiness probe succeeded
            self.assertTrue(fx.lock.is_file())
            probe = json.loads((fx.root / "readiness-probe.json").read_text())
            self.assertEqual(probe["url"], "http://127.0.0.1:8403/readiness")
            self.assertFalse(probe["lock_existed_before_ready"])

            # Config file permissions and contents
            conf_path = fx.root / "etc/miniflux/miniflux.conf"
            self.assertTrue(conf_path.is_file())
            self.assertEqual(stat.S_IMODE(conf_path.stat().st_mode), 0o640)
            conf_text = conf_path.read_text()
            self.assertIn("LISTEN_ADDR=127.0.0.1:8403\n", conf_text)
            self.assertIn("RUN_MIGRATIONS=1\n", conf_text)
            self.assertIn("TRUSTED_REVERSE_PROXY_NETWORKS=127.0.0.1/32,::1/128\n", conf_text)
            self.assertIn("BASE_URL=https://miniflux.fixture.example\n", conf_text)
            m_dsn = re.search(r"^DATABASE_URL=postgres://miniflux:([a-f0-9]{64})@127\.0\.0\.1:5432/miniflux\?sslmode=disable$", conf_text, re.M)
            self.assertIsNotNone(m_dsn, conf_text)
            db_pass = m_dsn.group(1)
            m_media = re.search(r"^MEDIA_PROXY_PRIVATE_KEY=([a-f0-9]{64})$", conf_text, re.M)
            self.assertIsNotNone(m_media, conf_text)
            media_key = m_media.group(1)

            # Plaintext admin password NEVER persisted in miniflux.conf and temp seed file cleaned up
            self.assertNotIn("ADMIN_PASSWORD", conf_text)
            self.assertNotIn("bootstrap-password", conf_text)
            self.assertEqual(list((fx.root / "etc/miniflux").glob(".af-admin-seed.*")), [])

            # Admin seeding ran with MASTER_USER / MASTER_PASS
            seed_obs = json.loads(fx.seed_log_file.read_text())
            self.assertEqual(seed_obs["username"], "admin")
            self.assertEqual(seed_obs["password_len"], len("bootstrap-password"))
            self.assertTrue(seed_obs["has_database_url"])

            # Secrets never appeared in command argv or installer stdout/stderr
            cmds = fx.commands_log()
            cmds_serialized = json.dumps(cmds)
            for secret in (db_pass, media_key, "bootstrap-password"):
                self.assertNotIn(secret, cmds_serialized)
                self.assertNotIn(secret, res.stdout + res.stderr)

            # PostgreSQL installed via apt, miniflux role+DB created, unrelated DB untouched
            apt_calls = [c for c in cmds if c[0] == "apt-get" and "install" in c]
            self.assertTrue(any("postgresql" in c for c in apt_calls))
            pg = fx.pg_state()
            self.assertIn("miniflux", pg["databases"])
            self.assertEqual(pg["databases"]["miniflux"]["data"], "schema-2.3.5")
            self.assertIn("miniflux", pg["roles"])
            self.assertEqual(pg["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")

            # Ownership provenance record created with 0600
            owner_file = fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json"
            self.assertTrue(owner_file.is_file())
            self.assertEqual(stat.S_IMODE(owner_file.stat().st_mode), 0o600)
            owner = json.loads(owner_file.read_text())
            self.assertEqual(owner["database"], "miniflux")
            self.assertEqual(owner["username"], "miniflux")
            self.assertEqual(owner["port"], "5432")
            self.assertEqual(owner["password_sha256"], hashlib.sha256(db_pass.encode()).hexdigest())

            # Hardened systemd unit uses single authoritative parser: ExecStart=miniflux -c <conf>, no EnvironmentFile
            unit_text = (fx.root / "etc/systemd/system/af-miniflux.service").read_text()
            self.assertIn("User=miniflux", unit_text)
            self.assertNotIn("EnvironmentFile=", unit_text)
            self.assertIn(
                f"ExecStart={fx.root / 'opt/miniflux/miniflux'} -c {fx.root / 'etc/miniflux/miniflux.conf'}",
                unit_text,
            )
            self.assertIn("NoNewPrivileges=yes", unit_text)
            self.assertIn("ProtectSystem=strict", unit_text)
            self.assertIn("ProtectHome=yes", unit_text)
            self.assertIn("PrivateTmp=yes", unit_text)
            self.assertIn("ReadWritePaths=" + str(fx.root / "var/lib/miniflux"), unit_text)

    def test_fresh_install_without_base_domain_custom_port_wildcard_bind_and_base_url_backfill(self):
        with MinifluxFixture() as fx:
            # Override get_base_domain in fixture common.sh to return empty initially
            for rel in ("opt/AetherFlow/packages/common.sh", "packages/common.sh"):
                p = fx.root / rel
                p.write_text(p.read_text().replace("get_base_domain() { printf 'fixture.example\\n'; }", "get_base_domain() { :; }"))

            # Reject privileged or out-of-range ports before mutation
            for bad_port in (80, 1023, 65536):
                bad = fx.run_install(port=bad_port, AF_TEST_LATEST_VERSION="2.3.5")
                self.assertNotEqual(bad.returncode, 0)
                self.assertFalse(fx.lock.exists())

            res = fx.run_install(port=18403, AF_TEST_LATEST_VERSION="2.3.5", AF_CONFIG_PASS="custom-admin-pw")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            conf_text = (fx.root / "etc/miniflux/miniflux.conf").read_text()
            self.assertIn("LISTEN_ADDR=127.0.0.1:18403\n", conf_text)
            self.assertIsNone(re.search(r"^BASE_URL=", conf_text, re.M))
            self.assertNotIn("custom-admin-pw", conf_text)
            seed_obs = json.loads(fx.seed_log_file.read_text())
            self.assertEqual(seed_obs["password_len"], len("custom-admin-pw"))

            # Now get_base_domain resolves: update backfills BASE_URL if missing
            for rel in ("opt/AetherFlow/packages/common.sh", "packages/common.sh"):
                p = fx.root / rel
                p.write_text(p.read_text().replace("get_base_domain() { :; }", "get_base_domain() { printf 'resolved.example\\n'; }"))

            # Wildcard IPv4 (0.0.0.0) probes 127.0.0.1 and backfills BASE_URL
            w4 = fx.run_install(action="update", port=18403, AF_BIND_ADDRESS="0.0.0.0", AF_TARGET_VERSION="2.3.6")
            self.assertEqual(w4.returncode, 0, w4.stdout + w4.stderr)
            conf_after_w4 = (fx.root / "etc/miniflux/miniflux.conf").read_text()
            self.assertIn("LISTEN_ADDR=0.0.0.0:18403\n", conf_after_w4)
            self.assertIn("BASE_URL=https://miniflux.resolved.example\n", conf_after_w4)
            self.assertEqual(json.loads((fx.root / "readiness-probe.json").read_text())["url"], "http://127.0.0.1:18403/readiness")

            # Wildcard IPv6 (:: and [::]) probes [::1] and formats LISTEN_ADDR cleanly
            for v6_bind in ("::", "[::]"):
                v6_res = fx.run_install(action="update", port=18403, AF_BIND_ADDRESS=v6_bind, AF_TARGET_VERSION="2.3.6")
                self.assertEqual(v6_res.returncode, 0, v6_res.stdout + v6_res.stderr)
                self.assertEqual(
                    json.loads((fx.root / "readiness-probe.json").read_text())["url"],
                    "http://[::1]:18403/readiness",
                )
            self.assertIn("LISTEN_ADDR=[::]:18403\n", (fx.root / "etc/miniflux/miniflux.conf").read_text())

            # Subpath BASE_URL preserved on update and root-level /readiness probe still succeeds
            subpath_conf = re.sub(
                r"^BASE_URL=.*$",
                "BASE_URL=https://rss.example.com/reader",
                (fx.root / "etc/miniflux/miniflux.conf").read_text(),
                flags=re.M,
            )
            fx.file("etc/miniflux/miniflux.conf", subpath_conf)
            sub_res = fx.run_install(action="update", port=18403, AF_TARGET_VERSION="2.3.6")
            self.assertEqual(sub_res.returncode, 0, sub_res.stdout + sub_res.stderr)
            self.assertIn("BASE_URL=https://rss.example.com/reader\n", (fx.root / "etc/miniflux/miniflux.conf").read_text())
            self.assertEqual(json.loads((fx.root / "readiness-probe.json").read_text())["url"], "http://127.0.0.1:18403/readiness")

    def test_armhf_maps_to_armv7_asset(self):
        with MinifluxFixture() as fx:
            fx.publish_release("2.3.5", arch="armv7")
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_ARCH="armhf")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(fx.lock.is_file())
            curl_urls = [c for c in fx.commands_log() if c[0] == "curl" and any("miniflux-linux-armv7" in a for a in c)]
            self.assertTrue(curl_urls, fx.commands_log())
            bin_calls = [c for c in fx.commands_log() if c[0] == "miniflux-bin"]
            self.assertTrue(any(c[2] == "armv7" for c in bin_calls), bin_calls)

    def test_non_5432_postgresql_port_end_to_end(self):
        with MinifluxFixture() as fx:
            # Fresh install on PG port 5433
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_PORT="5433")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            conf_text = (fx.root / "etc/miniflux/miniflux.conf").read_text()
            self.assertRegex(conf_text, r"(?m)^DATABASE_URL=postgres://miniflux:[a-f0-9]{64}@127\.0\.0\.1:5433/miniflux\?sslmode=disable$")
            owner = json.loads((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").read_text())
            self.assertEqual(owner["port"], "5433")

            # Update + rollback on PG port 5433 verifies --port=5433 is passed to pg_dump and psql restore
            fail_mig = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_FIXTURE_FAILURE="migration", AF_TEST_PG_PORT="5433")
            self.assertNotEqual(fail_mig.returncode, 0)
            pg = fx.pg_state()
            self.assertTrue(any(inv["port"] == "5433" for inv in pg["dump_invocations"]), pg["dump_invocations"])
            self.assertTrue(any(inv["port"] == "5433" for inv in pg["restore_invocations"]), pg["restore_invocations"])
            self.assertIn("5433", pg["psql_ports"])

            # Purge on PG port 5433 succeeds and drops DB/role using -p 5433
            rem = fx.run_remove(delete_data=True, AF_TEST_PG_PORT="5433")
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            pg_after = fx.pg_state()
            self.assertNotIn("miniflux", pg_after["databases"])
            self.assertNotIn("miniflux", pg_after["roles"])

    def test_pg_fail_closed_checks_and_alter_schema_rollback_and_no_password_leak(self):
        # 1. SHOW port failure aborts without falling back to 5432 or issuing DROP
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_SHOW_PORT_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())
            self.assertEqual(fx.pg_state()["dropped_databases"], [])
            self.assertEqual(fx.pg_state()["dropped_roles"], [])

        # 2. psql role existence check failure fails closed: no DROP, no provenance, pre-existing DB untouched
        with MinifluxFixture() as fx:
            st = fx.pg_state()
            st["databases"]["miniflux"] = {"owner": "miniflux", "data": "operator-precious-data"}
            st["roles"]["miniflux"] = {"password": "operator-secret"}
            fx.set_pg_state(st)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ROLE_CHECK_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())
            pg = fx.pg_state()
            self.assertEqual(pg["dropped_databases"], [])
            self.assertEqual(pg["dropped_roles"], [])
            self.assertEqual(pg["databases"]["miniflux"]["data"], "operator-precious-data")

        # 3. psql database existence check failure fails closed: no DROP, no provenance
        with MinifluxFixture() as fx:
            st = fx.pg_state()
            st["databases"]["miniflux"] = {"owner": "miniflux", "data": "operator-precious-data"}
            fx.set_pg_state(st)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_DB_CHECK_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())
            pg = fx.pg_state()
            self.assertEqual(pg["dropped_databases"], [])
            self.assertEqual(pg["databases"]["miniflux"]["data"], "operator-precious-data")

        # 4. ALTER SCHEMA failure rolls back newly created DB AND role immediately
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALTER_SCHEMA_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())
            pg = fx.pg_state()
            self.assertNotIn("miniflux", pg["databases"])
            self.assertNotIn("miniflux", pg["roles"])
            self.assertEqual(pg["dropped_databases"], ["miniflux"])
            self.assertEqual(pg["dropped_roles"], ["miniflux"])
            self.assertEqual(pg["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")

        # 5. CREATE ROLE failure does not leak generated DB password even if psql echoes SQL on stderr
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_CREATE_ROLE_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            self.assertNotIn("LOGIN PASSWORD", res.stdout + res.stderr)
            log_path = fx.root / "var/log/aetherflow/install-miniflux.log"
            if log_path.is_file():
                self.assertNotIn("LOGIN PASSWORD", log_path.read_text(errors="replace"))

    def test_admin_credential_validation_fails_before_mutation(self):
        bad_cases = (
            ("bad user!", "valid-password"),
            ("admin;drop", "valid-password"),
            ("admin", "short"),
            ("admin", " leading-space"),
            ("admin", "trailing-space "),
            ("", "valid-password"),
            ("admin", ""),
        )
        for bad_user, bad_pass in bad_cases:
            with self.subTest(user=bad_user, pw_len=len(bad_pass)), MinifluxFixture() as fx:
                res = fx.run_install(
                    AF_TEST_LATEST_VERSION="2.3.5",
                    AF_TEST_MASTER_USER=bad_user,
                    AF_TEST_MASTER_PASS=bad_pass,
                    AF_CONFIG_PASS="",
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse(fx.lock.exists())
                self.assertFalse((fx.root / "opt/miniflux/miniflux").exists())
                self.assertNotIn("miniflux", fx.pg_state()["databases"])
                self.assertEqual([c for c in fx.commands_log() if c[0] == "apt-get"], [])
                if bad_pass.strip():
                    self.assertNotIn(bad_pass, res.stdout + res.stderr)

    def test_port_stripping_and_config_backfill_on_update(self):
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            orig_dsn = next(
                line for line in (fx.root / "etc/miniflux/miniflux.conf").read_text().splitlines()
                if line.startswith("DATABASE_URL=")
            )
            # Simulate an older/operator-edited retained config containing PORT= and missing new managed keys
            fx.file(
                "etc/miniflux/miniflux.conf",
                f"PORT=9999\nLISTEN_ADDR=0.0.0.0:9999\n{orig_dsn}\nRUN_MIGRATIONS=1\n",
            )
            upd = fx.run_install(action="update", port=8403, AF_TARGET_VERSION="2.3.6")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            conf_after = (fx.root / "etc/miniflux/miniflux.conf").read_text()
            self.assertIsNone(re.search(r"^PORT=", conf_after, re.M), conf_after)
            self.assertIn("LISTEN_ADDR=127.0.0.1:8403\n", conf_after)
            self.assertIn("TRUSTED_REVERSE_PROXY_NETWORKS=127.0.0.1/32,::1/128\n", conf_after)
            m_media = re.search(r"^MEDIA_PROXY_PRIVATE_KEY=([a-f0-9]{64})$", conf_after, re.M)
            self.assertIsNotNone(m_media, conf_after)
            first_media_key = m_media.group(1)

            # Custom TRUSTED_REVERSE_PROXY_NETWORKS and existing MEDIA_PROXY_PRIVATE_KEY are preserved on next update
            custom_conf = conf_after.replace(
                "TRUSTED_REVERSE_PROXY_NETWORKS=127.0.0.1/32,::1/128",
                "TRUSTED_REVERSE_PROXY_NETWORKS=10.0.0.0/8",
            )
            fx.file("etc/miniflux/miniflux.conf", custom_conf)
            upd2 = fx.run_install(action="update", port=8403, AF_TARGET_VERSION="2.3.6")
            self.assertEqual(upd2.returncode, 0, upd2.stdout + upd2.stderr)
            conf_after2 = (fx.root / "etc/miniflux/miniflux.conf").read_text()
            self.assertIn("TRUSTED_REVERSE_PROXY_NETWORKS=10.0.0.0/8\n", conf_after2)
            self.assertIn(f"MEDIA_PROXY_PRIVATE_KEY={first_media_key}\n", conf_after2)

    def test_sha256_sidecar_verification_when_release_digest_absent(self):
        with MinifluxFixture() as fx:
            fx.publish_release("2.3.5", include_digest=False, include_sha256_file=True)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(fx.lock.is_file())

    def test_checksum_mismatch_and_missing_digest_fail_before_mutation(self):
        # Case 1: Corrupt RELEASE_JSON digest on fresh host -> zero mutations
        with MinifluxFixture() as fx:
            fx.publish_release("2.3.5", include_digest=True, corrupt_digest=True, include_sha256_file=True)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/miniflux/miniflux").exists())
            self.assertFalse((fx.root / "etc/miniflux/miniflux.conf").exists())
            self.assertFalse(fx.lock.exists())
            self.assertNotIn("miniflux", fx.pg_state()["databases"])

        # Case 2: Corrupt .sha256 sidecar when RELEASE_JSON digest absent
        with MinifluxFixture() as fx:
            fx.publish_release("2.3.5", include_digest=False, include_sha256_file=True, corrupt_sha256_file=True)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/miniflux/miniflux").exists())
            self.assertFalse(fx.lock.exists())

        # Case 3: Missing both digest and .sha256 sidecar -> fails closed
        with MinifluxFixture() as fx:
            fx.publish_release("2.3.5", include_digest=False, include_sha256_file=False)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((fx.root / "opt/miniflux/miniflux").exists())
            self.assertFalse(fx.lock.exists())

        # Case 4: Corrupt update checksum leaves previous v2.3.5 runtime intact
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            prev_bin = (fx.root / "opt/miniflux/miniflux").read_bytes()
            fx.publish_release("2.3.6", include_digest=True, corrupt_digest=True)
            res = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6")
            self.assertNotEqual(res.returncode, 0)
            self.assertEqual((fx.root / "opt/miniflux/miniflux").read_bytes(), prev_bin)
            self.assertEqual((fx.root / "opt/miniflux/.af-version").read_text().strip(), "2.3.5")
            self.assertEqual(fx.pg_state()["databases"]["miniflux"]["data"], "schema-2.3.5")

    def test_update_downgrade_refusal_retained_uninstall_and_reinstall(self):
        with MinifluxFixture() as fx:
            # Fresh install 2.3.5
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            conf_before = (fx.root / "etc/miniflux/miniflux.conf").read_text()
            sentinel = fx.file("var/lib/miniflux/operator-data.sentinel", "keep-me\n")
            fx.seed_log_file.unlink()

            # Update to 2.3.6
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            self.assertEqual((fx.root / "opt/miniflux/.af-version").read_text().strip(), "2.3.6")
            self.assertEqual((fx.root / "etc/miniflux/miniflux.conf").read_text(), conf_before)
            self.assertEqual(sentinel.read_text(), "keep-me\n")
            self.assertFalse(fx.seed_log_file.exists(), "Update must not re-seed admin")
            pg = fx.pg_state()
            self.assertIn("miniflux", pg["dumped_databases"])
            self.assertEqual(pg["databases"]["miniflux"]["data"], "schema-2.3.6")

            # Downgrade refused unless AF_ALLOW_DOWNGRADE=1
            fx.publish_release("2.3.4")
            down = fx.run_install(action="update", AF_TARGET_VERSION="2.3.4")
            self.assertNotEqual(down.returncode, 0)
            self.assertEqual((fx.root / "opt/miniflux/.af-version").read_text().strip(), "2.3.6")

            # Retained uninstall (DELETE_DATA=false)
            rem = fx.run_remove(delete_data=False)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertTrue((fx.root / "install/.miniflux.retained").is_file())
            self.assertFalse((fx.root / "opt/miniflux").exists())
            self.assertFalse((fx.root / "etc/systemd/system/af-miniflux.service").exists())
            self.assertTrue(sentinel.is_file())
            self.assertTrue((fx.root / "etc/miniflux/miniflux.conf").is_file())
            self.assertIn("miniflux", fx.pg_state()["databases"])
            self.assertEqual(fx.pg_state()["dropped_databases"], [])

            # Reinstall on new port preserves DATABASE_URL secret, MEDIA_PROXY_PRIVATE_KEY, and sentinel
            reinst = fx.run_install(action="reinstall", port=18403, AF_TARGET_VERSION="2.3.6")
            self.assertEqual(reinst.returncode, 0, reinst.stdout + reinst.stderr)
            self.assertTrue(fx.lock.is_file())
            self.assertEqual(sentinel.read_text(), "keep-me\n")
            conf_after = (fx.root / "etc/miniflux/miniflux.conf").read_text()
            self.assertIn("LISTEN_ADDR=127.0.0.1:18403\n", conf_after)
            for key_prefix in ("DATABASE_URL=", "MEDIA_PROXY_PRIVATE_KEY="):
                old_line = next(l for l in conf_before.splitlines() if l.startswith(key_prefix))
                new_line = next(l for l in conf_after.splitlines() if l.startswith(key_prefix))
                self.assertEqual(old_line, new_line)

    def test_failed_migration_rolls_back_only_miniflux_db_and_binary_without_stopping_pg(self):
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            bin_v1 = (fx.root / "opt/miniflux/miniflux").read_bytes()

            # Simulate failed migration on update to 2.3.6
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_FIXTURE_FAILURE="migration")
            self.assertNotEqual(upd.returncode, 0)

            # Binary and version receipt rolled back to 2.3.5
            self.assertEqual((fx.root / "opt/miniflux/miniflux").read_bytes(), bin_v1)
            self.assertEqual((fx.root / "opt/miniflux/.af-version").read_text().strip(), "2.3.5")
            self.assertTrue((fx.root / "active-af-miniflux.service").exists())

            # Only miniflux DB was dumped & restored back to schema-2.3.5; unrelated_db untouched; PG never stopped
            pg = fx.pg_state()
            self.assertEqual(pg["databases"]["miniflux"]["data"], "schema-2.3.5")
            self.assertEqual(pg["restored_databases"], ["miniflux"])
            self.assertEqual(pg["dumped_databases"], ["miniflux"])
            self.assertEqual(pg["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")
            self.assertNotIn("unrelated_db", pg["dumped_databases"])
            self.assertNotIn("unrelated_db", pg["restored_databases"])
            self.assertEqual(pg["pg_stops"], 0)

    def test_restore_failure_leaves_service_stopped_and_reports_incomplete_rollback(self):
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            upd = fx.run_install(
                action="update",
                AF_TARGET_VERSION="2.3.6",
                AF_FIXTURE_FAILURE="migration",
                AF_TEST_DB_RESTORE_FAIL="1",
            )
            self.assertNotEqual(upd.returncode, 0)
            self.assertFalse(
                (fx.root / "active-af-miniflux.service").exists(),
                "af-miniflux.service must remain stopped when database restore fails",
            )
            combined = upd.stdout + upd.stderr
            self.assertTrue(
                "incomplete_rollback" in combined or "Application recovery is incomplete" in combined,
                combined,
            )

    def test_failed_readiness_rolls_back_fresh_and_update_installs(self):
        # Fresh install readiness failure: lock NOT written, fresh DB & role cleaned up, unrelated DB & PG intact
        with MinifluxFixture() as fx:
            res = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.5",
                AF_FIXTURE_FAILURE="readiness",
                AF_READINESS_ATTEMPTS="2",
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/miniflux/miniflux").exists())
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())
            pg = fx.pg_state()
            self.assertNotIn("miniflux", pg["databases"])
            self.assertNotIn("miniflux", pg["roles"])
            self.assertEqual(pg["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")
            self.assertEqual(pg["pg_stops"], 0)

        # Update readiness failure after migration: restores DB to schema-2.3.5 and binary to 2.3.5
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            bin_v1 = (fx.root / "opt/miniflux/miniflux").read_bytes()
            upd = fx.run_install(
                action="update",
                AF_TARGET_VERSION="2.3.6",
                AF_FIXTURE_FAILURE="readiness",
                AF_READINESS_ATTEMPTS="2",
            )
            self.assertNotEqual(upd.returncode, 0)
            self.assertEqual((fx.root / "opt/miniflux/miniflux").read_bytes(), bin_v1)
            self.assertEqual((fx.root / "opt/miniflux/.af-version").read_text().strip(), "2.3.5")
            pg = fx.pg_state()
            self.assertEqual(pg["databases"]["miniflux"]["data"], "schema-2.3.5")
            self.assertEqual(pg["restored_databases"], ["miniflux"])
            self.assertEqual(pg["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")
            self.assertEqual(pg["pg_stops"], 0)

    def test_retained_unsafe_quoted_socket_and_database_url_file_refused(self):
        bad_configs = (
            "DATABASE_URL=mysql://miniflux:secret@127.0.0.1:3306/miniflux\n",
            "DATABASE_URL=sqlite:///var/lib/miniflux/miniflux.db\n",
            "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux;DROP\n",
            "LISTEN_ADDR=127.0.0.1:8403\n",
            "DATABASE_URL_FILE=/etc/miniflux/db.secret\nDATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\n",
            'DATABASE_URL="postgres://miniflux:secret@127.0.0.1:5432/miniflux?sslmode=disable"\n',
            "DATABASE_URL='postgres://miniflux:secret@127.0.0.1:5432/miniflux?sslmode=disable'\n",
            "DATABASE_URL=host=/run/postgresql port=5432 dbname=miniflux user=miniflux password=secret\n",
            "DATABASE_URL=postgres://miniflux:secret@%2Frun%2Fpostgresql/miniflux\n",
            "DATABASE_URL=postgres://miniflux:secret@/miniflux?host=%2Frun%2Fpostgresql\n",
            "DATABASE_URL=postgres://miniflux:secret@:5433/miniflux\n",
            "DATABASE_URL=postgres://miniflux@127.0.0.1:5432/miniflux\n",
            "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux?sslrootcert=/etc/ssl/ca.pem\n",
            "DATABASE_URL=user=miniflux password=secret host=127.0.0.1 port=5432 dbname=miniflux options=-csearch_path=public\n",
        )
        for bad_conf in bad_configs:
            with self.subTest(bad_conf=bad_conf.strip()), MinifluxFixture() as fx:
                fx.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
                self.assertNotEqual(res.returncode, 0)
                self.assertFalse(fx.lock.exists())
                self.assertFalse((fx.root / "opt/miniflux/miniflux").exists())
                self.assertEqual([c for c in fx.commands_log() if c[0] == "apt-get"], [])

    def test_retained_nondefault_database_backup_restore_sslmode_and_backup_failure_aborts_migration(self):
        with MinifluxFixture() as fx:
            # Seed a retained non-default PostgreSQL database with sslmode=require
            state = fx.pg_state()
            state["databases"]["custom_rss_db"] = {"owner": "custom_rss_user", "data": "custom-v1"}
            state["roles"]["custom_rss_user"] = {"password": "custom-secret-password"}
            fx.set_pg_state(state)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=postgres://custom_rss_user:custom-secret-password@127.0.0.1:5432/custom_rss_db?sslmode=require\n"
                "RUN_MIGRATIONS=1\n",
            )

            # Backup failure MUST abort before running -migrate
            fail_bk = fx.run_install(
                action="update",
                AF_TARGET_VERSION="2.3.6",
                AF_FIXTURE_FAILURE="db-backup",
                AF_TEST_PG_ALREADY_INSTALLED="1",
            )
            self.assertNotEqual(fail_bk.returncode, 0)
            self.assertEqual(fx.pg_state()["migrated_databases"], [])
            self.assertEqual(fx.pg_state()["databases"]["custom_rss_db"]["data"], "custom-v1")

            # Migration failure restores ONLY custom_rss_db, preserving PGSSLMODE=require on dump & restore
            fail_mig = fx.run_install(
                action="update",
                AF_TARGET_VERSION="2.3.6",
                AF_FIXTURE_FAILURE="migration",
                AF_TEST_PG_ALREADY_INSTALLED="1",
            )
            self.assertNotEqual(fail_mig.returncode, 0)
            pg = fx.pg_state()
            self.assertEqual(pg["dumped_databases"], ["custom_rss_db"])
            self.assertEqual(pg["restored_databases"], ["custom_rss_db"])
            self.assertEqual(pg["dump_invocations"][0]["sslmode"], "require")
            self.assertEqual(pg["restore_invocations"][0]["sslmode"], "require")
            self.assertEqual(pg["databases"]["custom_rss_db"]["data"], "custom-v1")
            self.assertEqual(pg["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")
            self.assertNotIn("miniflux", pg["databases"])

    def test_delete_data_purge_provenance_pg_down_drop_fail_force_and_warning(self):
        # 1. Valid installer-owned purge on PG >= 13 uses WITH (FORCE) and drops ONLY miniflux DB & role
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            sentinel = fx.file("var/lib/miniflux/operator-data.sentinel", "purge-me\n")
            res = fx.run_remove(delete_data=True)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/miniflux").exists())
            self.assertFalse((fx.root / "var/lib/miniflux").exists())
            self.assertFalse((fx.root / "etc/miniflux").exists())
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())
            self.assertFalse(sentinel.exists())
            pg = fx.pg_state()
            self.assertNotIn("miniflux", pg["databases"])
            self.assertNotIn("miniflux", pg["roles"])
            self.assertEqual(pg["dropped_databases"], ["miniflux"])
            self.assertEqual(pg["dropped_roles"], ["miniflux"])
            self.assertTrue(any("WITH (FORCE)" in sql for sql in pg["drop_sql_log"]), pg["drop_sql_log"])
            self.assertEqual(pg["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")
            self.assertIn("unrelated_role", pg["roles"])
            self.assertEqual(pg["pg_stops"], 0)
            apt_removes = [c for c in fx.commands_log() if c[0] == "apt-get" and any(x in c for x in ("remove", "purge", "autoremove"))]
            self.assertEqual(apt_removes, [])

        # 2. Valid purge on PG 12 falls back to pg_terminate_backend + DROP DATABASE (no WITH (FORCE))
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            res = fx.run_remove(delete_data=True, AF_TEST_PG_SERVER_VERSION_NUM="120015")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            pg = fx.pg_state()
            self.assertEqual(pg["dropped_databases"], ["miniflux"])
            self.assertTrue(any("pg_terminate_backend" in sql for sql in pg["drop_sql_log"]), pg["drop_sql_log"])
            self.assertFalse(any("WITH (FORCE)" in sql for sql in pg["drop_sql_log"]), pg["drop_sql_log"])

        # 3. Purge with PG down fails BEFORE removing unit/binary/config/data/provenance, and retry succeeds
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            fail_down = fx.run_remove(delete_data=True, AF_TEST_PG_DOWN="1", AF_PG_READY_ATTEMPTS="2")
            self.assertNotEqual(fail_down.returncode, 0)
            self.assertTrue((fx.root / "etc/systemd/system/af-miniflux.service").is_file())
            self.assertTrue((fx.root / "opt/miniflux/miniflux").is_file())
            self.assertTrue((fx.root / "etc/miniflux/miniflux.conf").is_file())
            self.assertTrue((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file())
            self.assertTrue(fx.lock.is_file())
            self.assertIn("miniflux", fx.pg_state()["databases"])

            # Retry once PostgreSQL is available again succeeds cleanly
            retry = fx.run_remove(delete_data=True)
            self.assertEqual(retry.returncode, 0, retry.stdout + retry.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertNotIn("miniflux", fx.pg_state()["databases"])

        # 4. Purge with PG DROP failure leaves unit/binary/config/data/provenance intact for retry
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            fail_drop = fx.run_remove(delete_data=True, AF_TEST_PG_DROP_FAIL="1")
            self.assertNotEqual(fail_drop.returncode, 0)
            self.assertTrue((fx.root / "etc/systemd/system/af-miniflux.service").is_file())
            self.assertTrue((fx.root / "opt/miniflux/miniflux").is_file())
            self.assertTrue((fx.root / "etc/miniflux/miniflux.conf").is_file())
            self.assertTrue((fx.root / "var/lib/miniflux").is_dir())
            self.assertTrue((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file())
            self.assertTrue(fx.lock.is_file())
            self.assertIn("miniflux", fx.pg_state()["databases"])

            # Retry succeeds once DROP works
            retry = fx.run_remove(delete_data=True)
            self.assertEqual(retry.returncode, 0, retry.stdout + retry.stderr)
            self.assertFalse(fx.lock.exists())
            self.assertNotIn("miniflux", fx.pg_state()["databases"])

        # 5. Missing ownership provenance -> fails closed, keeps DB, config, data, and lock
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            (fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").unlink()
            res = fx.run_remove(delete_data=True)
            self.assertNotEqual(res.returncode, 0)
            self.assertTrue((fx.root / "etc/miniflux/miniflux.conf").is_file())
            self.assertTrue((fx.root / "var/lib/miniflux").is_dir())
            self.assertIn("miniflux", fx.pg_state()["databases"])
            self.assertEqual(fx.pg_state()["dropped_databases"], [])

        # 6. Altered DATABASE_URL in config -> fails closed
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            fx.file("etc/miniflux/miniflux.conf", "LISTEN_ADDR=127.0.0.1:8403\nDATABASE_URL=postgres://unrelated_role:unrelated-secret-password@127.0.0.1:5432/unrelated_db\n")
            res = fx.run_remove(delete_data=True)
            self.assertNotEqual(res.returncode, 0)
            self.assertEqual(fx.pg_state()["dropped_databases"], [])
            self.assertEqual(fx.pg_state()["databases"]["unrelated_db"]["data"], "unrelated-app-data-v1")

        # 7. Standalone sentinel purge (no config, no ownership file) warns about skipped DB/role drop
        with MinifluxFixture() as fx:
            sentinel = fx.file("var/lib/miniflux/operator-data.sentinel", "history\n")
            fx.file("install/.miniflux.lock", "installed\n")
            res = fx.run_remove(delete_data=True)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse(sentinel.exists())
            self.assertFalse(fx.lock.exists())
            self.assertEqual(fx.pg_state()["dropped_databases"], [])
            self.assertIn("left behind", res.stdout + res.stderr)

    def test_existing_postgresql_not_reinstalled_and_unmanaged_db_refused(self):
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            apt_calls = [c for c in fx.commands_log() if c[0] == "apt-get" and "install" in c]
            self.assertFalse(any("postgresql" in c for c in apt_calls))

        with MinifluxFixture() as fx:
            state = fx.pg_state()
            state["databases"]["miniflux"] = {"owner": "miniflux", "data": "preexisting-operator-data"}
            state["roles"]["miniflux"] = {"password": "operator-password"}
            fx.set_pg_state(state)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertEqual(fx.pg_state()["databases"]["miniflux"]["data"], "preexisting-operator-data")

    def test_key_value_dsn_single_quoted_trailing_password_and_double_quote_refusal(self):
        # 1. Trailing single-quoted password (ends with ') is accepted and passed verbatim to pg_dump/psql
        with MinifluxFixture() as fx:
            state = fx.pg_state()
            state["databases"]["kv_db"] = {"owner": "kv_user", "data": "kv-v1"}
            state["roles"]["kv_user"] = {"password": "my secret"}
            fx.set_pg_state(state)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=user=kv_user host=127.0.0.1 port=5432 dbname=kv_db password='my secret'\n"
                "RUN_MIGRATIONS=1\n",
            )
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_TEST_PG_ALREADY_INSTALLED="1")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            pg = fx.pg_state()
            self.assertEqual(pg["dumped_databases"], ["kv_db"])
            self.assertEqual(pg["dump_invocations"][0]["pgpassword"], "my secret")
            self.assertEqual(pg["dump_invocations"][0]["sslmode"], "")

            # Remover also accepts single-quoted trailing password when matching provenance
            owner_record = {
                "format": 1,
                "application": "miniflux",
                "backend": "postgres",
                "database": "kv_db",
                "host": "127.0.0.1",
                "port": "5432",
                "username": "kv_user",
                "password_sha256": hashlib.sha256(b"my secret").hexdigest(),
            }
            logs_dir = fx.root / "opt/AetherFlow/logs"
            logs_dir.mkdir(parents=True, exist_ok=True)
            logs_dir.chmod(0o700)
            owner_file = logs_dir / "miniflux_database_owner.json"
            owner_file.write_text(json.dumps(owner_record, sort_keys=True) + "\n", encoding="utf-8")
            owner_file.chmod(0o600)
            rem = fx.run_remove(delete_data=True)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertNotIn("kv_db", fx.pg_state()["databases"])
            self.assertNotIn("kv_user", fx.pg_state()["roles"])

        # 2. Backslash-escaped single quote & backslash inside single-quoted key=value password
        with MinifluxFixture() as fx:
            esc_pw = "my 'sec\\ret'"
            state = fx.pg_state()
            state["databases"]["kv_esc"] = {"owner": "kv_user", "data": "esc-v1"}
            state["roles"]["kv_user"] = {"password": esc_pw}
            fx.set_pg_state(state)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=user=kv_user host=127.0.0.1 dbname=kv_esc password='my \\'sec\\\\ret\\''\n"
                "RUN_MIGRATIONS=1\n",
            )
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_TEST_PG_ALREADY_INSTALLED="1")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            self.assertEqual(fx.pg_state()["dump_invocations"][0]["pgpassword"], esc_pw)

        # 3. Double quotes in key=value DSN value refused pre-mutation (installer)
        for bad_kv in (
            'DATABASE_URL=user=miniflux password="abc" host=127.0.0.1 dbname=miniflux\n',
            'DATABASE_URL=user=miniflux host=127.0.0.1 dbname=miniflux password="abc"\n',
            'DATABASE_URL="user=miniflux password=abc host=127.0.0.1 dbname=miniflux"\n',
            "DATABASE_URL='user=miniflux password=abc host=127.0.0.1 dbname=miniflux'\n",
        ):
            with self.subTest(bad_kv=bad_kv.strip()), MinifluxFixture() as fx:
                fx.file(
                    "etc/miniflux/miniflux.conf",
                    "# Miniflux configuration (AetherFlow Managed)\n" + bad_kv,
                )
                res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
                self.assertNotEqual(res.returncode, 0)
                self.assertEqual([c for c in fx.commands_log() if c[0] == "apt-get"], [])
                self.assertFalse(fx.lock.exists())

    def test_nonlocal_tcp_omitted_sslmode_defaults_pgsslmode_require(self):
        with MinifluxFixture() as fx:
            state = fx.pg_state()
            state["databases"]["remote_rss"] = {"owner": "remote_user", "data": "remote-v1"}
            state["roles"]["remote_user"] = {"password": "remote-secret-password"}
            fx.set_pg_state(state)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=postgres://remote_user:remote-secret-password@db.internal.example:5432/remote_rss\n"
                "RUN_MIGRATIONS=1\n",
            )
            # Remote host must NOT require local PostgreSQL installed, and omitted sslmode exports PGSSLMODE=require
            fail_mig = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_FIXTURE_FAILURE="migration")
            self.assertNotEqual(fail_mig.returncode, 0)
            pg = fx.pg_state()
            self.assertEqual(pg["dump_invocations"][0]["sslmode"], "require")
            self.assertEqual(pg["restore_invocations"][0]["sslmode"], "require")
            self.assertEqual(pg["databases"]["remote_rss"]["data"], "remote-v1")

    def test_stale_provenance_refused_on_fresh_install_and_record_only_purge(self):
        # 1. Stale provenance record with no miniflux.conf -> fresh install refuses pre-mutation with recovery instructions
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            (fx.root / "etc/miniflux/miniflux.conf").unlink()
            fx.lock.unlink(missing_ok=True)
            offset = len(fx.commands_log())
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr
            self.assertIn("stale database ownership record", combined)
            self.assertIn("DELETE_DATA=true", combined)
            self.assertEqual([c for c in fx.commands_log()[offset:] if c[0] in ("apt-get", "curl")], [])
            self.assertTrue((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file())
            self.assertFalse(fx.lock.exists())

            # 2. Record-only purge succeeds when pg_database.datdba matches recorded role
            rem = fx.run_remove(delete_data=True)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertNotIn("miniflux", fx.pg_state()["databases"])
            self.assertNotIn("miniflux", fx.pg_state()["roles"])
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())
            self.assertIn("unrelated_db", fx.pg_state()["databases"])

        # 3. Record-only purge refuses when pg_database.datdba is a different role
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            (fx.root / "etc/miniflux/miniflux.conf").unlink()
            st = fx.pg_state()
            st["databases"]["miniflux"]["owner"] = "different_owner"
            fx.set_pg_state(st)
            rem = fx.run_remove(delete_data=True)
            self.assertNotEqual(rem.returncode, 0)
            self.assertIn("different_owner", rem.stdout + rem.stderr)
            self.assertIn("miniflux", fx.pg_state()["databases"])
            self.assertIn("miniflux", fx.pg_state()["roles"])
            self.assertTrue((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file())

        # 4. Record-only purge refuses when recorded role owns another database
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            (fx.root / "etc/miniflux/miniflux.conf").unlink()
            st = fx.pg_state()
            st["databases"]["other_app_db"] = {"owner": "miniflux", "data": "precious"}
            fx.set_pg_state(st)
            rem = fx.run_remove(delete_data=True)
            self.assertNotEqual(rem.returncode, 0)
            self.assertIn("miniflux", fx.pg_state()["databases"])
            self.assertIn("other_app_db", fx.pg_state()["databases"])

        # 5. Record-only purge refuses untrusted provenance file permissions (0644)
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            (fx.root / "etc/miniflux/miniflux.conf").unlink()
            (fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").chmod(0o644)
            rem = fx.run_remove(delete_data=True)
            self.assertNotEqual(rem.returncode, 0)
            self.assertIn("miniflux", fx.pg_state()["databases"])

    def test_bcrypt_password_limit_af_pass_precedence_min_version_and_master_user_edges(self):
        # 1. Passwords > 72 bytes (ASCII and multibyte UTF-8) refused pre-mutation
        for bad_pw in ("a" * 73, "é" * 37):
            with self.subTest(pw_bytes=len(bad_pw.encode("utf-8"))), MinifluxFixture() as fx:
                res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_CONFIG_PASS=bad_pw)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("72 bytes", res.stdout + res.stderr)
                self.assertNotIn(bad_pw, res.stdout + res.stderr)
                self.assertEqual([c for c in fx.commands_log() if c[0] == "apt-get"], [])
                self.assertFalse(fx.lock.exists())

        # 2. Exact 72-byte password accepted; AF_PASS honored over MASTER_PASS, AF_CONFIG_PASS over AF_PASS
        with MinifluxFixture() as fx:
            exact_72 = "p" * 72
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_CONFIG_PASS="", AF_PASS=exact_72)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(json.loads(fx.seed_log_file.read_text())["password_len"], 72)

        with MinifluxFixture() as fx:
            res = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.5",
                AF_CONFIG_PASS="config-wins-123",
                AF_PASS="af-pass-loses",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(json.loads(fx.seed_log_file.read_text())["password_len"], len("config-wins-123"))

        # 3. AF_TARGET_VERSION < 2.2.9 refused pre-mutation; 2.2.9 accepted
        for old_ver in ("2.2.8", "v2.2.8", "2.2.9-rc1", "2.1.0"):
            with self.subTest(old_ver=old_ver), MinifluxFixture() as fx:
                res = fx.run_install(AF_TARGET_VERSION=old_ver)
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("2.2.9", res.stdout + res.stderr)
                self.assertEqual([c for c in fx.commands_log() if c[0] in ("apt-get", "curl")], [])
                self.assertFalse(fx.lock.exists())

        with MinifluxFixture() as fx:
            fx.publish_release("2.2.9")
            res = fx.run_install(AF_TARGET_VERSION="2.2.9")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual((fx.root / "opt/miniflux/.af-version").read_text().strip(), "2.2.9")

        # 4. MASTER_USER edge cases _x and x-
        for edge_user in ("_x", "x-"):
            with self.subTest(master_user=edge_user), MinifluxFixture() as fx:
                res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_MASTER_USER=edge_user)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(json.loads(fx.seed_log_file.read_text())["username"], edge_user)

    def test_unmanaged_distro_config_and_missing_local_postgresql_refused_pre_mutation(self):
        # 1. Existing unmanaged (distro) miniflux.conf without header/lock/provenance refused pre-mutation
        with MinifluxFixture() as fx:
            distro_conf = "LISTEN_ADDR=127.0.0.1:8080\nDATABASE_URL=postgres://miniflux:distro@127.0.0.1:5432/miniflux\n"
            fx.file("etc/miniflux/miniflux.conf", distro_conf)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("unmanaged", res.stdout + res.stderr)
            self.assertEqual((fx.root / "etc/miniflux/miniflux.conf").read_text(), distro_conf)
            self.assertEqual([c for c in fx.commands_log() if c[0] == "apt-get"], [])
            self.assertFalse(fx.lock.exists())

        # 2. Retained managed local DSN on host with NO PostgreSQL installed refused before installing PostgreSQL
        with MinifluxFixture() as fx:
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux?sslmode=disable\n",
            )
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("no local PostgreSQL", res.stdout + res.stderr)
            self.assertEqual([c for c in fx.commands_log() if c[0] == "apt-get"], [])
            self.assertFalse(fx.lock.exists())

    def test_empty_config_backfill_single_readiness_wait_logfile_logs_0700_and_locale_sql(self):
        with MinifluxFixture() as fx:
            # Pre-create /opt/AetherFlow/logs with permissive 0755 to verify tightening to 0700
            logs_dir = fx.root / "opt/AetherFlow/logs"
            logs_dir.mkdir(parents=True, exist_ok=True)
            logs_dir.chmod(0o755)
            custom_install_log = fx.root / "var/log/aetherflow/custom-miniflux-install.log"
            res = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.5",
                AF_READINESS_ATTEMPTS="3",
                LOGFILE=str(custom_install_log),
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(stat.S_IMODE(logs_dir.stat().st_mode), 0o700)
            self.assertTrue(custom_install_log.is_file())
            self.assertIn("installation complete", custom_install_log.read_text(errors="replace"))

            # CREATE DATABASE includes UTF8 + C.UTF-8 locale for non-UTF8 cluster safety
            create_sql = fx.pg_state()["create_db_sql_log"]
            self.assertTrue(
                any("LC_COLLATE 'C.UTF-8' LC_CTYPE 'C.UTF-8'" in s for s in create_sql),
                create_sql,
            )

            # Single readiness wait: /readiness probed once (not twice) when AF_READINESS_ATTEMPTS is set
            probes = [json.loads(l) for l in (fx.root / "readiness-probes.jsonl").read_text().splitlines() if l.strip()]
            self.assertEqual(len(probes), 1, probes)

            # Empty TRUSTED_REVERSE_PROXY_NETWORKS=, MEDIA_PROXY_PRIVATE_KEY=, BASE_URL=, RUN_MIGRATIONS= backfilled
            orig_dsn = next(
                l for l in (fx.root / "etc/miniflux/miniflux.conf").read_text().splitlines()
                if l.startswith("DATABASE_URL=")
            )
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                f"{orig_dsn}\n"
                "RUN_MIGRATIONS=\n"
                "TRUSTED_REVERSE_PROXY_NETWORKS=   \n"
                "MEDIA_PROXY_PRIVATE_KEY=\n"
                "BASE_URL=\n",
            )
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            conf_after = (fx.root / "etc/miniflux/miniflux.conf").read_text()
            self.assertEqual(len(re.findall(r"(?m)^TRUSTED_REVERSE_PROXY_NETWORKS=", conf_after)), 1, conf_after)
            self.assertEqual(len(re.findall(r"(?m)^MEDIA_PROXY_PRIVATE_KEY=", conf_after)), 1, conf_after)
            self.assertEqual(len(re.findall(r"(?m)^BASE_URL=", conf_after)), 1, conf_after)
            self.assertEqual(len(re.findall(r"(?m)^RUN_MIGRATIONS=", conf_after)), 1, conf_after)
            self.assertIn("RUN_MIGRATIONS=1\n", conf_after)
            self.assertIn("TRUSTED_REVERSE_PROXY_NETWORKS=127.0.0.1/32,::1/128\n", conf_after)
            self.assertRegex(conf_after, r"(?m)^MEDIA_PROXY_PRIVATE_KEY=[a-f0-9]{64}$")
            self.assertIn("BASE_URL=https://miniflux.fixture.example\n", conf_after)

            # Custom LOGFILE honored by remover
            custom_remove_log = fx.root / "var/log/aetherflow/custom-miniflux-remove.log"
            rem = fx.run_remove(delete_data=True, LOGFILE=str(custom_remove_log))
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertTrue(custom_remove_log.is_file())
            self.assertIn("removed successfully", custom_remove_log.read_text(errors="replace"))

    def test_large_release_json_e2big_and_false_null_fields(self):
        with MinifluxFixture() as fx:
            fx.publish_release(
                "2.3.6",
                extra_release_fields={
                    "draft": False,
                    "prerelease": False,
                    "author": None,
                    "body": None,
                },
                pad_bytes=160_000,
            )
            rel_size = (fx.release_dir / "2.3.6" / "release.json").stat().st_size
            self.assertGreater(rel_size, 131_072)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.6")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(fx.lock.is_file())
            self.assertEqual((fx.root / "opt/miniflux/.af-version").read_text().strip(), "2.3.6")

    def test_remover_refuses_database_url_file_quoted_and_socket_dsns(self):
        bad_dsns = (
            "DATABASE_URL_FILE=/etc/miniflux/db.secret\nDATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\n",
            'DATABASE_URL="postgres://miniflux:secret@127.0.0.1:5432/miniflux?sslmode=disable"\n',
            "DATABASE_URL='postgres://miniflux:secret@127.0.0.1:5432/miniflux?sslmode=disable'\n",
            'DATABASE_URL=user=miniflux password="secret" host=127.0.0.1 dbname=miniflux\n',
            "DATABASE_URL=host=/run/postgresql port=5432 dbname=miniflux user=miniflux password=secret\n",
            "DATABASE_URL=postgres://miniflux:secret@%2Frun%2Fpostgresql/miniflux\n",
            "DATABASE_URL=postgres://miniflux:secret@/miniflux?host=/run/postgresql\n",
        )
        for bad_conf in bad_dsns:
            with self.subTest(bad_conf=bad_conf.strip()), MinifluxFixture() as fx:
                self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
                fx.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                rem = fx.run_remove(delete_data=True)
                self.assertNotEqual(rem.returncode, 0)
                self.assertIn("miniflux", fx.pg_state()["databases"])
                self.assertEqual(fx.pg_state()["dropped_databases"], [])
                self.assertTrue((fx.root / "etc/miniflux/miniflux.conf").is_file())
                self.assertTrue((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file())
                self.assertTrue(fx.lock.is_file())

    def test_failed_pg_drop_on_fresh_rollback_keeps_provenance_and_safe_rm_rf_retry(self):
        # 1. Failed PG drop during fresh-install rollback keeps provenance record + prints error line
        with MinifluxFixture() as fx:
            res = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.5",
                AF_FIXTURE_FAILURE="readiness",
                AF_READINESS_ATTEMPTS="2",
                AF_TEST_PG_DROP_FAIL="1",
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertIn("[ERROR]", res.stdout + res.stderr)
            self.assertTrue(
                (fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file(),
                "Provenance record must be preserved when fresh-install PG drop fails",
            )
            self.assertIn("miniflux", fx.pg_state()["databases"])

            # Recovery via record-only purge succeeds once PG drop works
            rem = fx.run_remove(delete_data=True)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertNotIn("miniflux", fx.pg_state()["databases"])
            self.assertNotIn("miniflux", fx.pg_state()["roles"])
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())

        # 2. Remover purge retry after safe_rm_rf mountpoint refusal preserves provenance until retry succeeds
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            blocked_etc = str(fx.root / "etc/miniflux")
            first = fx.run_remove(delete_data=True, AF_TEST_MOUNTPOINT_PATH=blocked_etc)
            self.assertNotEqual(first.returncode, 0)
            self.assertTrue((fx.root / "etc/miniflux/miniflux.conf").is_file())
            self.assertTrue(
                (fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file(),
                "Provenance record must remain until /etc/miniflux purge succeeds",
            )
            self.assertTrue(fx.lock.is_file())

            # Retry once mountpoint is unmounted succeeds cleanly
            retry = fx.run_remove(delete_data=True)
            self.assertEqual(retry.returncode, 0, retry.stdout + retry.stderr)
            self.assertFalse((fx.root / "etc/miniflux").exists())
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())
            self.assertFalse(fx.lock.exists())

    def test_round4_source_guards_scram_role_and_opt_0755(self):
        installer_src = (ROOT / "packages/package/install/installpackage-miniflux").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-miniflux").read_text(encoding="utf-8")
        self.assertIn('write_lock "$PACKAGE_NAME" 9>&-', installer_src)
        self.assertIn('retained_lock_path "$PACKAGE_NAME"', installer_src)
        self.assertIn("af_mkdir_p_0755 /opt", installer_src)
        self.assertNotIn("mkdir -p /install /run/lock /opt", installer_src)
        self.assertNotIn("_pg_role_cnt", remover_src)

        with MinifluxFixture() as fx:
            opt_dir = fx.root / "opt"
            opt_dir.chmod(0o700)
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(stat.S_IMODE(opt_dir.stat().st_mode), 0o755)

            conf_text = (fx.root / "etc/miniflux/miniflux.conf").read_text(encoding="utf-8")
            m_dsn = re.search(r"^DATABASE_URL=postgres://miniflux:([a-f0-9]{64})@127\.0\.0\.1:5432/miniflux\?sslmode=disable$", conf_text, re.M)
            self.assertIsNotNone(m_dsn, conf_text)
            db_pass = m_dsn.group(1)

            pg = fx.pg_state()
            role_sqls = pg["create_role_sql_log"]
            self.assertEqual(len(role_sqls), 1, role_sqls)
            role_sql = role_sqls[0]
            self.assertIn("SET log_statement = 'none';", role_sql)
            self.assertNotIn(db_pass, role_sql)

            stored_verifier = pg["roles"]["miniflux"]["password"]
            m_scram = re.fullmatch(
                r"SCRAM-SHA-256\$(\d+):([A-Za-z0-9+/]+=*)\$([A-Za-z0-9+/]+=*):([A-Za-z0-9+/]+=*)",
                stored_verifier,
            )
            self.assertIsNotNone(m_scram, stored_verifier)
            iterations = int(m_scram.group(1))
            salt = base64.b64decode(m_scram.group(2))
            stored_key = base64.b64decode(m_scram.group(3))
            server_key = base64.b64decode(m_scram.group(4))
            salted = hashlib.pbkdf2_hmac("sha256", db_pass.encode("utf-8"), salt, iterations)
            expected_client_key = hmac.new(salted, b"Client Key", hashlib.sha256).digest()
            expected_stored_key = hashlib.sha256(expected_client_key).digest()
            expected_server_key = hmac.new(salted, b"Server Key", hashlib.sha256).digest()
            self.assertEqual(stored_key, expected_stored_key)
            self.assertEqual(server_key, expected_server_key)

    def test_round4_silent_fresh_install_failures_print_error(self):
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ENABLE_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr
            self.assertIn("[ERROR]", combined)
            self.assertIn("postgresql.service", combined)
            self.assertFalse(fx.lock.exists())
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())

        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_SERVICE_RESTART_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr
            self.assertIn("[ERROR]", combined)
            self.assertIn("af-miniflux.service", combined)
            self.assertFalse(fx.lock.exists())

    def test_round4_admin_seed_file_unlinked_even_when_etc_rollback_fails(self):
        with MinifluxFixture() as fx:
            blocked_app = str(fx.root / "opt/miniflux")
            res = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.5",
                AF_FIXTURE_FAILURE="admin-seed",
                AF_TEST_FAIL_RESTORE_PATH=blocked_app,
            )
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr
            self.assertIn("[ERROR]", combined)
            self.assertIn(f"injected-restore-failure {blocked_app}", combined)
            self.assertIn("incomplete_rollback", combined)
            self.assertFalse(fx.lock.exists())
            # Rolling back /opt/miniflux failed, so miniflux_rollback_hook was skipped.
            self.assertTrue((fx.root / "opt/miniflux").is_dir(), "Expected /opt/miniflux to remain when rollback fails")
            etc_dir = fx.root / "etc/miniflux"
            self.assertTrue(etc_dir.is_dir(), "Expected /etc/miniflux to remain on disk")
            self.assertTrue(
                (fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file(),
                "Expected provenance record to remain when rollback hook is skipped",
            )
            self.assertEqual(
                list(etc_dir.glob(".af-admin-seed.*")),
                [],
                "Plaintext admin seed file must be unlinked before exit even when rollback fails",
            )
            self.assertEqual(
                list((fx.root / "run").glob("miniflux-seed.*")),
                [],
                "Temporary tmpfs admin seed directory must be removed before exit even when rollback fails",
            )

    def test_round4_inherited_exported_release_json_above_128kib_no_e2big(self):
        with MinifluxFixture() as fx:
            fx.publish_release("2.3.6", pad_bytes=160_000)
            rel_size = (fx.release_dir / "2.3.6" / "release.json").stat().st_size
            self.assertGreater(rel_size, 131_072)
            res = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.6",
                RELEASE_JSON="pre-exported-caller-value",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(fx.lock.is_file())
            self.assertEqual((fx.root / "opt/miniflux/.af-version").read_text().strip(), "2.3.6")

    def test_round4_browser_download_url_pinning_binary_and_sidecar(self):
        cases = (
            ("off-origin-binary", {"asset_download_url": "https://evil.example/miniflux-linux-amd64"}),
            ("cross-tag-binary", {"asset_download_url": "https://github.com/miniflux/v2/releases/download/2.3.5/miniflux-linux-amd64"}),
            ("off-origin-sidecar", {"sidecar_download_url": "https://evil.example/miniflux-linux-amd64.sha256"}),
            ("cross-tag-sidecar", {"sidecar_download_url": "https://github.com/miniflux/v2/releases/download/2.3.5/miniflux-linux-amd64.sha256"}),
        )
        for label, overrides in cases:
            with self.subTest(case=label), MinifluxFixture() as fx:
                fx.publish_release("2.3.6", **overrides)
                res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.6")
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("[ERROR]", res.stdout + res.stderr)
                self.assertFalse((fx.root / "opt/miniflux/miniflux").exists())
                self.assertFalse(fx.lock.exists())
                dl_curls = [c for c in fx.commands_log() if c[0] == "curl" and any("releases/download/" in a or "evil.example" in a for a in c)]
                self.assertEqual(dl_curls, [], dl_curls)

    def test_round4_dsn_parser_libpq_parity_installer_and_remover(self):
        bad_dsns = (
            ("double-slash-path", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432//miniflux\n"),
            ("uppercase-postgres-scheme", "DATABASE_URL=POSTGRES://miniflux:secret@127.0.0.1:5432/miniflux\n"),
            ("mixedcase-postgresql-scheme", "DATABASE_URL=Postgresql://miniflux:secret@127.0.0.1:5432/miniflux\n"),
            ("c0-fs-1c", "DATABASE_URL=user=miniflux\x1cpassword=secret host=127.0.0.1 dbname=miniflux\n"),
            ("c0-us-1f", "DATABASE_URL=user=miniflux\x1fpassword=secret host=127.0.0.1 dbname=miniflux\n"),
            ("c0-tab", "DATABASE_URL=user=miniflux\tpassword=secret host=127.0.0.1 dbname=miniflux\n"),
            ("c0-bel", "DATABASE_URL=postgres://miniflux:sec\x07ret@127.0.0.1:5432/miniflux\n"),
            ("del-7f", "DATABASE_URL=postgres://miniflux:sec\x7fret@127.0.0.1:5432/miniflux\n"),
            ("c1-nel-85", "DATABASE_URL=user=miniflux\x85password=secret host=127.0.0.1 dbname=miniflux\n"),
            ("non-ascii-nbsp", "DATABASE_URL=user=miniflux\u00a0password=secret host=127.0.0.1 dbname=miniflux\n"),
            ("non-ascii-lsep", "DATABASE_URL=user=miniflux\u2028password=secret host=127.0.0.1 dbname=miniflux\n"),
            ("non-ascii-ideographic-space", "DATABASE_URL=user=miniflux\u3000password=secret host=127.0.0.1 dbname=miniflux\n"),
            ("non-ascii-port-kv-fullwidth", "DATABASE_URL=user=miniflux password=secret host=127.0.0.1 port=\uff15\uff14\uff13\uff12 dbname=miniflux\n"),
            ("non-ascii-port-kv-arabic", "DATABASE_URL=user=miniflux password=secret host=127.0.0.1 port=\u0665\u0664\u0663\u0662 dbname=miniflux\n"),
            ("non-ascii-port-uri-query", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1/miniflux?port=\uff15\uff14\uff13\uff12\n"),
            ("kv-empty-quoted-port", "DATABASE_URL=user=miniflux password=secret host=127.0.0.1 dbname=miniflux port=''\n"),
            ("kv-empty-trailing-port", "DATABASE_URL=user=miniflux password=secret host=127.0.0.1 dbname=miniflux port=\n"),
            ("kv-empty-quoted-sslmode", "DATABASE_URL=user=miniflux password=secret host=127.0.0.1 dbname=miniflux sslmode=''\n"),
            ("kv-empty-trailing-sslmode", "DATABASE_URL=user=miniflux password=secret host=127.0.0.1 dbname=miniflux sslmode=\n"),
            ("uri-empty-query-port", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1/miniflux?port=\n"),
            ("uri-empty-query-sslmode", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1/miniflux?sslmode=\n"),
        )
        with MinifluxFixture() as fx_inst:
            for label, bad_conf in bad_dsns:
                with self.subTest(side="installer", case=label):
                    (fx_inst.root / "commands.jsonl").unlink(missing_ok=True)
                    fx_inst.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    res = fx_inst.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
                    self.assertNotEqual(res.returncode, 0, f"Installer unexpectedly accepted {label}")
                    self.assertEqual([c for c in fx_inst.commands_log() if c[0] == "apt-get"], [])
                    self.assertFalse(fx_inst.lock.exists())

        with MinifluxFixture() as fx_rem:
            self.assertEqual(fx_rem.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            for label, bad_conf in bad_dsns:
                with self.subTest(side="remover", case=label):
                    fx_rem.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    rem = fx_rem.run_remove(delete_data=True)
                    self.assertNotEqual(rem.returncode, 0, f"Remover unexpectedly accepted {label}")
                    self.assertIn("miniflux", fx_rem.pg_state()["databases"])
                    self.assertEqual(fx_rem.pg_state()["dropped_databases"], [])
                    self.assertTrue(fx_rem.lock.is_file())

        # Key=value host=LOCALHOST must be recognized as local on both installer and remover
        with MinifluxFixture() as fx:
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=user=miniflux password=secret host=LOCALHOST port=5432 dbname=miniflux\n",
            )
            # Without local PostgreSQL installed, LOCALHOST must be treated as local and refused pre-mutation
            res_no_pg = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertNotEqual(res_no_pg.returncode, 0)
            self.assertIn("no local PostgreSQL", res_no_pg.stdout + res_no_pg.stderr)
            self.assertEqual([c for c in fx.commands_log() if c[0] == "apt-get"], [])

        with MinifluxFixture() as fx:
            st = fx.pg_state()
            st["databases"]["miniflux"] = {"owner": "miniflux", "data": "localhost-v1"}
            st["roles"]["miniflux"] = {"password": "local-secret-password"}
            fx.set_pg_state(st)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=user=miniflux password=local-secret-password host=LOCALHOST port=5432 dbname=miniflux\n"
                "RUN_MIGRATIONS=1\n",
            )
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_TEST_PG_ALREADY_INSTALLED="1")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            # Local host with omitted sslmode must NOT force PGSSLMODE=require
            self.assertEqual(fx.pg_state()["dump_invocations"][0]["sslmode"], "")

            # Remover also accepts host=LOCALHOST when provenance records localhost
            owner_record = {
                "format": 1,
                "application": "miniflux",
                "backend": "postgres",
                "database": "miniflux",
                "host": "localhost",
                "port": "5432",
                "username": "miniflux",
                "password_sha256": hashlib.sha256(b"local-secret-password").hexdigest(),
            }
            logs_dir = fx.root / "opt/AetherFlow/logs"
            logs_dir.mkdir(parents=True, exist_ok=True)
            logs_dir.chmod(0o700)
            owner_file = logs_dir / "miniflux_database_owner.json"
            owner_file.write_text(json.dumps(owner_record, sort_keys=True) + "\n", encoding="utf-8")
            owner_file.chmod(0o600)
            rem = fx.run_remove(delete_data=True)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertNotIn("miniflux", fx.pg_state()["databases"])
            self.assertNotIn("miniflux", fx.pg_state()["roles"])

    def test_round5_admin_seed_signal_traps_tmpfs_and_stale_sweep(self):
        # 1. SIGTERM, SIGINT, and SIGHUP during admin seed + failed rollback (miniflux_rollback_hook skipped) must unlink
        #    seed file and tmpfs dir via HUP/INT/TERM trap alone.
        for mode, expected_rc in (("admin-seed-sigterm", 143), ("admin-seed-sigint", 130), ("admin-seed-sighup", 129)):
            with self.subTest(signal_mode=mode), MinifluxFixture() as fx:
                blocked_app = str(fx.root / "opt/miniflux")
                prev_hup = signal.signal(signal.SIGHUP, signal.SIG_DFL) if mode == "admin-seed-sighup" else None
                try:
                    res = fx.run_install(
                        AF_TEST_LATEST_VERSION="2.3.5",
                        AF_FIXTURE_FAILURE=mode,
                        AF_TEST_FAIL_RESTORE_PATH=blocked_app,
                    )
                finally:
                    if prev_hup is not None:
                        signal.signal(signal.SIGHUP, prev_hup)
                self.assertEqual(res.returncode, expected_rc, res.stdout + res.stderr)
                self.assertFalse(fx.lock.exists())
                # Prove rollback actually failed (incomplete_rollback emitted, /opt/miniflux and /etc/miniflux
                # present, and miniflux_rollback_hook was skipped leaving provenance on disk), so the INT/TERM
                # trap — not rollback hook cleanup — unlinked the seed artifacts.
                self.assertIn(f"injected-restore-failure {blocked_app}", res.stdout + res.stderr)
                self.assertIn("incomplete_rollback", res.stdout + res.stderr)
                self.assertTrue((fx.root / "opt/miniflux").is_dir(), "Expected /opt/miniflux to remain when rollback fails")
                etc_dir = fx.root / "etc/miniflux"
                self.assertTrue(etc_dir.is_dir(), "Expected /etc/miniflux to remain on disk")
                self.assertTrue(
                    (fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file(),
                    "Expected provenance record to remain when rollback hook is skipped",
                )
                # Prove the seed file was actually created under /run/miniflux-seed.* before the signal hit
                seen_file = fx.root / "seed-path-seen.txt"
                self.assertTrue(seen_file.is_file(), "Expected admin seed step to run before signal")
                seed_path = Path(seen_file.read_text(encoding="utf-8").strip())
                self.assertTrue(seed_path.parent.name.startswith("miniflux-seed."), str(seed_path))
                self.assertFalse(seed_path.exists(), f"Seed file survived signal: {seed_path}")
                self.assertFalse(seed_path.parent.exists(), f"Seed dir survived signal: {seed_path.parent}")
                self.assertEqual(list((fx.root / "run").glob("miniflux-seed.*")), [])
                self.assertEqual(list((fx.root / "etc/miniflux").glob(".af-admin-seed.*")), [])

        # 2. Stale .af-admin-seed.*, .af-config.*, and /run/miniflux-seed.* swept post-flock before staging/backup;
        #    symlinks matching the pattern are NEVER followed or unlinked.
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            etc_dir = fx.root / "etc/miniflux"
            stale_seed = etc_dir / ".af-admin-seed.stale123"
            stale_seed.write_text("ADMIN_PASSWORD=leaked-plaintext\n", encoding="utf-8")
            stale_cfg = etc_dir / ".af-config.stale456"
            stale_cfg.write_text("DATABASE_URL=secret\n", encoding="utf-8")
            sentinel_target = fx.root / "var/lib/miniflux/do-not-delete.txt"
            sentinel_target.write_text("keep-me\n", encoding="utf-8")
            symlink_seed = etc_dir / ".af-admin-seed.symlink"
            symlink_seed.symlink_to(sentinel_target)
            stale_run_dir = fx.root / "run/miniflux-seed.stale789"
            stale_run_dir.mkdir(parents=True, exist_ok=True)
            (stale_run_dir / "seed.conf").write_text("ADMIN_PASSWORD=leaked-tmpfs\n", encoding="utf-8")

            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            self.assertFalse(stale_seed.exists(), "Stale .af-admin-seed.* regular file must be swept")
            self.assertFalse(stale_cfg.exists(), "Stale .af-config.* regular file must be swept")
            self.assertFalse(stale_run_dir.exists(), "Stale /run/miniflux-seed.* dir must be swept")
            # Symlink and its target must be untouched
            self.assertTrue(symlink_seed.is_symlink(), "Symlink matching stale pattern must not be unlinked")
            self.assertEqual(sentinel_target.read_text(encoding="utf-8"), "keep-me\n")
            # Backup snapshots created by stage_app_archive must NOT contain the swept stale files
            backups = list((fx.root / "opt").glob("miniflux.af-backup.*"))
            self.assertTrue(backups, "Expected stage_app_archive backup directory")
            for bdir in backups:
                self.assertEqual(list(bdir.rglob(".af-admin-seed.stale123")), [], str(bdir))
                self.assertEqual(list(bdir.rglob(".af-config.stale456")), [], str(bdir))

    def test_round5_config_whitespace_and_retained_sync_line_splitting(self):
        # 1. Non-comment lines with control chars (other than tab) or Unicode whitespace refused on installer & remover
        bad_configs = (
            ("vt-database-url", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\n\vDATABASE_URL=postgres://evil:x@127.0.0.1:5432/other\n"),
            ("ff-database-url", "\fDATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\n"),
            ("nel-database-url", "\u0085DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\n"),
            ("nbsp-database-url-file", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\n\u00a0DATABASE_URL_FILE=/etc/miniflux/db.secret\n"),
            ("nbsp-before-equals", "DATABASE_URL\u00a0=postgres://miniflux:secret@127.0.0.1:5432/miniflux\n"),
            ("vt-other-key", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\n\vPORT=9999\n"),
            ("lone-cr-interior", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\nLISTEN_ADDR=127.0.0.1:8403\rPORT=9999\n"),
            ("lsep-line", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\nBASE_URL=https://a.example\u2028PORT=9999\n"),
            ("vt-before-comment", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux\n\v# disguised\n"),
        )
        with MinifluxFixture() as fx_inst:
            for label, bad_conf in bad_configs:
                with self.subTest(side="installer", case=label):
                    (fx_inst.root / "commands.jsonl").unlink(missing_ok=True)
                    fx_inst.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    res = fx_inst.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
                    self.assertNotEqual(res.returncode, 0, f"Installer unexpectedly accepted {label}")
                    self.assertEqual([c for c in fx_inst.commands_log() if c[0] == "apt-get"], [])
                    self.assertFalse(fx_inst.lock.exists())

        with MinifluxFixture() as fx_rem:
            self.assertEqual(fx_rem.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            for label, bad_conf in bad_configs:
                with self.subTest(side="remover", case=label):
                    fx_rem.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    rem = fx_rem.run_remove(delete_data=True)
                    self.assertNotEqual(rem.returncode, 0, f"Remover unexpectedly accepted {label}")
                    self.assertIn("miniflux", fx_rem.pg_state()["databases"])
                    self.assertEqual(fx_rem.pg_state()["dropped_databases"], [])
                    self.assertTrue(fx_rem.lock.is_file())

        # 2. Retained-config sync uses split("\n") + single trailing \r (matching Go bufio.ScanLines):
        #    comments containing \v or lone \r are NOT split into new lines, and CRLF works cleanly.
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            orig_dsn = next(
                l for l in (fx.root / "etc/miniflux/miniflux.conf").read_text(encoding="utf-8").splitlines()
                if l.startswith("DATABASE_URL=")
            )
            crlf_conf = (
                "# Miniflux configuration (AetherFlow Managed)\r\n"
                "# operator note\vNOT_A_KEY=1\r\n"
                "LISTEN_ADDR=127.0.0.1:8403\r\n"
                f"{orig_dsn}\r\n"
                "RUN_MIGRATIONS=1\r\n"
            )
            (fx.root / "etc/miniflux/miniflux.conf").write_bytes(crlf_conf.encode("utf-8"))
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            synced = (fx.root / "etc/miniflux/miniflux.conf").read_text(encoding="utf-8")
            synced_lines = synced[:-1].split("\n")
            self.assertIn("# operator note\vNOT_A_KEY=1", synced_lines, synced_lines)
            self.assertNotIn("NOT_A_KEY=1", synced_lines, synced_lines)
            self.assertNotIn("", synced_lines, "Retained-config sync must not append extra blank lines")

    def test_round5_zero_admin_recovery_after_interrupted_fresh_install(self):
        # 1. Interrupted fresh install (SIGKILL before admin seeding): config + provenance + migrated DB exist
        #    with 0 users and NO package lock.
        with MinifluxFixture() as fx:
            failed = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.5",
                AF_FIXTURE_FAILURE="admin-seed-sigkill",
            )
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(fx.lock.exists())
            self.assertTrue((fx.root / "etc/miniflux/miniflux.conf").is_file())
            self.assertTrue((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file())
            self.assertEqual(fx.pg_state()["databases"]["miniflux"]["users"], 0)
            # SIGKILL also left the tmpfs seed dir behind; confirm post-flock sweep removes it on recovery!
            self.assertTrue(list((fx.root / "run").glob("miniflux-seed.*")))
            # Simulate pending archive cleared before operator retries install
            for bdir in (fx.root / "opt").glob("miniflux.af-backup.*"):
                shutil.rmtree(bdir)
            fx.seed_log_file.unlink(missing_ok=True)

            # Retry takes the retained path, sweeps the stale tmpfs seed dir, detects no lock + 0 users
            # after -migrate, and seeds the admin!
            recovered = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(recovered.returncode, 0, recovered.stdout + recovered.stderr)
            self.assertTrue(fx.lock.is_file())
            self.assertEqual(list((fx.root / "run").glob("miniflux-seed.*")), [])
            self.assertTrue(fx.seed_log_file.is_file(), "Recovery install must seed admin when DB has 0 users")
            seed_obs = json.loads(fx.seed_log_file.read_text(encoding="utf-8"))
            self.assertEqual(seed_obs["username"], "admin")
            self.assertEqual(fx.pg_state()["databases"]["miniflux"]["users"], 1)

            # 2. Normal reinstall after DELETE_DATA=false uninstall (no lock, users == 1) must NOT re-seed admin
            #    even when MASTER_PASS is empty/unavailable.
            rem = fx.run_remove(delete_data=False)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertFalse(fx.lock.exists())
            fx.seed_log_file.unlink(missing_ok=True)

            reinst = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_MASTER_PASS="")
            self.assertEqual(reinst.returncode, 0, reinst.stdout + reinst.stderr)
            self.assertTrue(fx.lock.is_file())
            self.assertFalse(fx.seed_log_file.exists(), "Reinstall with existing users must not re-seed admin")
            self.assertEqual(fx.pg_state()["databases"]["miniflux"]["users"], 1)

    def test_round5_dsn_canonical_port_and_bracketed_hosts_installer_and_remover(self):
        # 1. Bracketed hosts in key=value, URI query, and bracketed IPv6 URI without port refused on BOTH sides
        bad_dsns = (
            ("kv-bracketed-ipv6", "DATABASE_URL=user=miniflux password=secret host=[::1] port=5432 dbname=miniflux\n"),
            ("kv-bracketed-ipv4", "DATABASE_URL=user=miniflux password=secret host=[127.0.0.1] port=5432 dbname=miniflux\n"),
            ("uri-query-bracketed-ipv6", "DATABASE_URL=postgres://miniflux:secret@/miniflux?host=[::1]&port=5432\n"),
            ("uri-bracketed-ipv6-no-port", "DATABASE_URL=postgres://miniflux:secret@[::1]/miniflux\n"),
            ("uri-bracketed-ipv6-query-port-only", "DATABASE_URL=postgres://miniflux:secret@[::1]/miniflux?port=5432\n"),
            ("uri-bracketed-ipv6-empty-colon", "DATABASE_URL=postgres://miniflux:secret@[::1]:/miniflux\n"),
        )
        with MinifluxFixture() as fx_inst:
            for label, bad_conf in bad_dsns:
                with self.subTest(side="installer", case=label):
                    (fx_inst.root / "commands.jsonl").unlink(missing_ok=True)
                    fx_inst.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    res = fx_inst.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
                    self.assertNotEqual(res.returncode, 0, f"Installer unexpectedly accepted {label}")
                    self.assertEqual([c for c in fx_inst.commands_log() if c[0] == "apt-get"], [])
                    self.assertFalse(fx_inst.lock.exists())

        with MinifluxFixture() as fx_rem:
            self.assertEqual(fx_rem.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            for label, bad_conf in bad_dsns:
                with self.subTest(side="remover", case=label):
                    fx_rem.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    rem = fx_rem.run_remove(delete_data=True)
                    self.assertNotEqual(rem.returncode, 0, f"Remover unexpectedly accepted {label}")
                    self.assertIn("miniflux", fx_rem.pg_state()["databases"])
                    self.assertEqual(fx_rem.pg_state()["dropped_databases"], [])
                    self.assertTrue(fx_rem.lock.is_file())

        # 2. Accepted parity cases on BOTH installer and remover:
        #    - key=value leading-zero port (05432 -> 5432) with bare IPv6 host=::1
        #    - URI bracketed IPv6 WITH explicit port ([::1]:5432)
        #    - URI with empty host/dbname/user/password query params ignored (matching lib/pq) + leading-zero ?port=05432
        good_cases = (
            ("kv-ipv6-leading-zero-port", "::1", "DATABASE_URL=user=miniflux password=local-secret-password host=::1 port=05432 dbname=miniflux\n"),
            ("uri-ipv6-with-port", "::1", "DATABASE_URL=postgres://miniflux:local-secret-password@[::1]:5432/miniflux?sslmode=disable\n"),
            ("uri-empty-non-port-query-and-leading-zero-port", "127.0.0.1", "DATABASE_URL=postgres://miniflux:local-secret-password@127.0.0.1/miniflux?host=&dbname=&user=&password=&port=05432&sslmode=disable\n"),
        )
        for label, expected_host, dsn_line in good_cases:
            with self.subTest(case=label), MinifluxFixture() as fx:
                st = fx.pg_state()
                st["databases"]["miniflux"] = {"owner": "miniflux", "data": "v1", "users": 1}
                st["roles"]["miniflux"] = {"password": "local-secret-password"}
                fx.set_pg_state(st)
                fx.file(
                    "etc/miniflux/miniflux.conf",
                    "# Miniflux configuration (AetherFlow Managed)\n"
                    "LISTEN_ADDR=127.0.0.1:8403\n"
                    + dsn_line
                    + "RUN_MIGRATIONS=1\n",
                )
                upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_TEST_PG_ALREADY_INSTALLED="1")
                self.assertEqual(upd.returncode, 0, f"{label}: {upd.stdout + upd.stderr}")
                self.assertEqual(fx.pg_state()["dump_invocations"][0]["port"], "5432")

                owner_record = {
                    "format": 1,
                    "application": "miniflux",
                    "backend": "postgres",
                    "database": "miniflux",
                    "host": expected_host,
                    "port": "5432",
                    "username": "miniflux",
                    "password_sha256": hashlib.sha256(b"local-secret-password").hexdigest(),
                }
                logs_dir = fx.root / "opt/AetherFlow/logs"
                logs_dir.mkdir(parents=True, exist_ok=True)
                logs_dir.chmod(0o700)
                owner_file = logs_dir / "miniflux_database_owner.json"
                owner_file.write_text(json.dumps(owner_record, sort_keys=True) + "\n", encoding="utf-8")
                owner_file.chmod(0o600)
                rem = fx.run_remove(delete_data=True)
                self.assertEqual(rem.returncode, 0, f"{label} remove: {rem.stdout + rem.stderr}")
                self.assertNotIn("miniflux", fx.pg_state()["databases"])
                self.assertNotIn("miniflux", fx.pg_state()["roles"])

    def test_round5_source_guards_and_no_pre_mutation_opt_chmod(self):
        installer_src = (ROOT / "packages/package/install/installpackage-miniflux").read_text(encoding="utf-8")
        # Keep write_lock fd 9 close
        self.assertIn('write_lock "$PACKAGE_NAME" 9>&-', installer_src)
        # Dead "*" and "" readiness branches removed
        self.assertNotIn('""|"*"|"0.0.0.0"', installer_src)
        self.assertNotIn('""|"0.0.0.0"', installer_src)
        self.assertIn('"0.0.0.0"|"127.0.0.1"|"localhost")', installer_src)
        # No early af_mkdir_p_0755 /opt before flock
        flock_pos = installer_src.index("flock -n 9")
        self.assertNotIn("af_mkdir_p_0755 /opt", installer_src[:flock_pos])
        # Retained-config sync uses split("\n"), not splitlines()
        self.assertNotIn(".splitlines()", installer_src)
        # Wrapped error messages on previously unwrapped calls
        self.assertIn("Failed to queue ${APP_LABEL} version receipt", installer_src)
        self.assertIn("Failed to write systemd unit ${UNIT_PATH}", installer_src)
        self.assertIn("Failed to commit ${APP_LABEL} version receipt", installer_src)

        # Pre-mutation refusal must NOT chmod /opt from 0700 to 0755
        with MinifluxFixture() as fx:
            opt_dir = fx.root / "opt"
            opt_dir.chmod(0o700)
            res = fx.run_install(AF_TARGET_VERSION="2.1.0")
            self.assertNotEqual(res.returncode, 0)
            self.assertEqual(stat.S_IMODE(opt_dir.stat().st_mode), 0o700)

    def test_round6_zero_user_check_app_role_local_and_remote_no_secret_in_argv(self):
        # 1. Local retained unlocked DB with 0 users: runs as app role (NEVER runuser -u postgres),
        #    uses --no-password, PGCONNECT_TIMEOUT=5, long options, SET search_path=pg_catalog + public.users,
        #    and never puts DB password in argv/commands.jsonl.
        with MinifluxFixture() as fx:
            local_secret = "local-role-check-secret-7890"
            st = fx.pg_state()
            st["databases"]["miniflux"] = {"owner": "miniflux", "data": "v1", "users": 0}
            st["roles"]["miniflux"] = {"password": local_secret}
            fx.set_pg_state(st)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                f"DATABASE_URL=postgres://miniflux:{local_secret}@127.0.0.1:5432/miniflux?sslmode=disable\n"
                "RUN_MIGRATIONS=1\n",
            )
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            pg = fx.pg_state()
            self.assertEqual(pg["superuser_users_queries"], 0)
            self.assertEqual(pg["databases"]["miniflux"]["users"], 1)
            checks = pg["user_check_invocations"]
            self.assertEqual(len(checks), 2, checks)
            for chk in checks:
                self.assertEqual(chk["host"], "127.0.0.1")
                self.assertEqual(chk["port"], "5432")
                self.assertEqual(chk["username"], "miniflux")
                self.assertEqual(chk["dbname"], "miniflux")
                self.assertTrue(chk["has_no_password"])
                self.assertEqual(chk["pgconnect_timeout"], "5")
                self.assertTrue(chk["has_pgpassword"])
                self.assertEqual(chk["pgpassword_sha256"], hashlib.sha256(local_secret.encode("utf-8")).hexdigest())
                self.assertIn("pg_catalog.to_regclass('users')", chk["sql"])
                self.assertIn("pg_catalog.current_schemas(false)", chk["sql"])
                self.assertIn("SET search_path = pg_catalog;", chk["sql"])
                self.assertIn("SELECT 1 FROM public.users LIMIT 1;", chk["sql"])
                self.assertIn("--host=127.0.0.1", chk["args"])
                self.assertIn("--port=5432", chk["args"])
                self.assertIn("--username=miniflux", chk["args"])
                self.assertIn("--dbname=miniflux", chk["args"])
            cmds = fx.commands_log()
            cmds_json = json.dumps(cmds)
            self.assertNotIn(local_secret, cmds_json)
            self.assertNotIn(local_secret, res.stdout + res.stderr)
            self.assertFalse(
                any(c[0] == "runuser" and "postgres" in c and any("users" in a for a in c) for c in cmds),
                cmds,
            )

        # 2. Remote retained unlocked DB with 0 users: runs as app role with PGSSLMODE=require,
        #    PGCONNECT_TIMEOUT=5, --no-password, never calls env PGPASSWORD or runuser -u postgres.
        with MinifluxFixture() as fx:
            remote_secret = "remote-role-check-secret-9876"
            st = fx.pg_state()
            st["databases"]["remote_rss"] = {"owner": "remote_user", "data": "remote-v1", "users": 0}
            st["roles"]["remote_user"] = {"password": remote_secret}
            fx.set_pg_state(st)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                f"DATABASE_URL=postgres://remote_user:{remote_secret}@db.internal.example:5432/remote_rss\n"
                "RUN_MIGRATIONS=1\n",
            )
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            pg = fx.pg_state()
            self.assertEqual(pg["superuser_users_queries"], 0)
            self.assertEqual(pg["databases"]["remote_rss"]["users"], 1)
            checks = pg["user_check_invocations"]
            self.assertEqual(len(checks), 2, checks)
            for chk in checks:
                self.assertEqual(chk["host"], "db.internal.example")
                self.assertEqual(chk["port"], "5432")
                self.assertEqual(chk["username"], "remote_user")
                self.assertEqual(chk["dbname"], "remote_rss")
                self.assertEqual(chk["sslmode"], "require")
                self.assertTrue(chk["has_no_password"])
                self.assertEqual(chk["pgconnect_timeout"], "5")
                self.assertTrue(chk["has_pgpassword"])
                self.assertEqual(chk["pgpassword_sha256"], hashlib.sha256(remote_secret.encode("utf-8")).hexdigest())
                self.assertIn("pg_catalog.to_regclass('users')", chk["sql"])
                self.assertIn("pg_catalog.current_schemas(false)", chk["sql"])
                self.assertIn("SET search_path = pg_catalog;", chk["sql"])
                self.assertIn("SELECT 1 FROM public.users LIMIT 1;", chk["sql"])
                self.assertIn("--host=db.internal.example", chk["args"])
                self.assertIn("--port=5432", chk["args"])
                self.assertIn("--username=remote_user", chk["args"])
                self.assertIn("--dbname=remote_rss", chk["args"])
            cmds = fx.commands_log()
            cmds_json = json.dumps(cmds)
            self.assertNotIn(remote_secret, cmds_json)
            self.assertNotIn(remote_secret, res.stdout + res.stderr)
            self.assertFalse(any(c[0] == "runuser" and "postgres" in c for c in cmds), cmds)

    def test_round6_zero_user_pre_validation_refuses_before_staging_and_migration(self):
        # Unlocked retained config with 0 users (or missing public.users table) + missing admin password
        # must refuse BEFORE stage_app_archive, pg_dump, and -migrate (no full rollback needed).
        for label, db_meta in (
            ("zero-users", {"owner": "miniflux", "data": "v1", "users": 0, "users_table_exists": True}),
            ("pre-migrate-no-table", {"owner": "miniflux", "data": "empty", "users": 0, "users_table_exists": False}),
        ):
            with self.subTest(case=label), MinifluxFixture() as fx:
                st = fx.pg_state()
                st["databases"]["miniflux"] = dict(db_meta)
                st["roles"]["miniflux"] = {"password": "local-secret-password"}
                fx.set_pg_state(st)
                fx.file(
                    "etc/miniflux/miniflux.conf",
                    "# Miniflux configuration (AetherFlow Managed)\n"
                    "LISTEN_ADDR=127.0.0.1:8403\n"
                    "DATABASE_URL=postgres://miniflux:local-secret-password@127.0.0.1:5432/miniflux?sslmode=disable\n"
                    "RUN_MIGRATIONS=1\n",
                )
                res = fx.run_install(
                    AF_TEST_LATEST_VERSION="2.3.5",
                    AF_TEST_PG_ALREADY_INSTALLED="1",
                    AF_TEST_MASTER_PASS="",
                    AF_CONFIG_PASS="",
                )
                self.assertNotEqual(res.returncode, 0)
                combined = res.stdout + res.stderr
                self.assertIn("[ERROR]", combined)
                self.assertIn("refusing to stage/migrate", combined)
                self.assertFalse(fx.lock.exists())
                # No staging backup, no pg_dump, no migration, no rollback
                self.assertEqual(list((fx.root / "opt").glob("miniflux.af-backup.*")), [])
                pg = fx.pg_state()
                self.assertEqual(pg["dumped_databases"], [])
                self.assertEqual(pg["migrated_databases"], [])
                self.assertEqual(pg["restored_databases"], [])
                cmds = fx.commands_log()
                self.assertFalse(any(c[0] == "pg_dump" for c in cmds), cmds)
                self.assertFalse(any(c[0] == "miniflux-bin" and "-migrate" in c for c in cmds), cmds)

    def test_round6_remover_sweeps_stale_run_seed_dirs_before_purge_user(self):
        # 1. DELETE_DATA=true sweeps regular files + rmdirs stale /run/miniflux-seed.* while never
        #    following symlinks (neither top-level symlinked dir nor symlinked child file).
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            run_dir = fx.root / "run"
            stale_dir = run_dir / "miniflux-seed.stale001"
            stale_dir.mkdir(parents=True, exist_ok=True)
            (stale_dir / "seed.conf").write_text("ADMIN_PASSWORD=leaked-plaintext\n", encoding="utf-8")

            outside_dir = fx.root / "var/tmp/outside-keep-dir"
            outside_dir.mkdir(parents=True, exist_ok=True)
            outside_file = outside_dir / "keep.txt"
            outside_file.write_text("do-not-touch\n", encoding="utf-8")
            symlink_dir = run_dir / "miniflux-seed.symlink"
            symlink_dir.symlink_to(outside_dir)

            mixed_dir = run_dir / "miniflux-seed.withlink"
            mixed_dir.mkdir(parents=True, exist_ok=True)
            (mixed_dir / "seed.conf").write_text("ADMIN_PASSWORD=leaked-mixed\n", encoding="utf-8")
            (mixed_dir / "link").symlink_to(outside_file)

            rem = fx.run_remove(delete_data=True)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertFalse(stale_dir.exists(), "Stale /run/miniflux-seed.* dir must be removed by remover")
            self.assertTrue(symlink_dir.is_symlink(), "Symlink matching miniflux-seed.* must not be followed/removed")
            self.assertEqual(outside_file.read_text(encoding="utf-8"), "do-not-touch\n")
            self.assertFalse((mixed_dir / "seed.conf").exists(), "Regular file inside stale seed dir must be unlinked")
            self.assertTrue((mixed_dir / "link").is_symlink(), "Symlink child inside stale seed dir must not be unlinked")
            self.assertIn("WARNING: Stale Miniflux seed directory survived sweep", rem.stderr)

        # 2. DELETE_DATA=false also sweeps stale /run/miniflux-seed.*
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            stale_dir = fx.root / "run/miniflux-seed.stale002"
            stale_dir.mkdir(parents=True, exist_ok=True)
            (stale_dir / "seed.conf").write_text("ADMIN_PASSWORD=leaked-retained\n", encoding="utf-8")
            rem = fx.run_remove(delete_data=False)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertFalse(stale_dir.exists())

    def test_round6_tab_stripped_database_url_64k_line_limit_and_leading_hyphen_host(self):
        # 1. Tab-padded DATABASE_URL accepted on BOTH installer and remover (matching Go strings.TrimSpace)
        with MinifluxFixture() as fx:
            st = fx.pg_state()
            st["databases"]["miniflux"] = {"owner": "miniflux", "data": "v1", "users": 1}
            st["roles"]["miniflux"] = {"password": "local-secret-password"}
            fx.set_pg_state(st)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=\tpostgres://miniflux:local-secret-password@127.0.0.1:5432/miniflux?sslmode=disable\t\n"
                "RUN_MIGRATIONS=1\n",
            )
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_TEST_PG_ALREADY_INSTALLED="1")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)

            owner_record = {
                "format": 1,
                "application": "miniflux",
                "backend": "postgres",
                "database": "miniflux",
                "host": "127.0.0.1",
                "port": "5432",
                "username": "miniflux",
                "password_sha256": hashlib.sha256(b"local-secret-password").hexdigest(),
            }
            logs_dir = fx.root / "opt/AetherFlow/logs"
            logs_dir.mkdir(parents=True, exist_ok=True)
            logs_dir.chmod(0o700)
            owner_file = logs_dir / "miniflux_database_owner.json"
            owner_file.write_text(json.dumps(owner_record, sort_keys=True) + "\n", encoding="utf-8")
            owner_file.chmod(0o600)
            rem = fx.run_remove(delete_data=True)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertNotIn("miniflux", fx.pg_state()["databases"])

        # 2. Lines >= 65536 bytes (comment or key=value) and leading-hyphen hostnames refused on BOTH sides
        long_comment = "# " + ("a" * 65534) + "\n"
        long_value = "BASE_URL=https://example.com/" + ("b" * 65507) + "\n"
        self.assertEqual(len(long_comment.rstrip("\n").encode("utf-8")), 65536)
        self.assertEqual(len(long_value.rstrip("\n").encode("utf-8")), 65536)
        valid_dsn = "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux?sslmode=disable\n"
        bad_confs = (
            ("64k-comment-line", long_comment + valid_dsn),
            ("64k-value-line", valid_dsn + long_value),
            ("leading-hyphen-uri-host", "DATABASE_URL=postgres://miniflux:secret@-evil.example:5432/miniflux\n"),
            ("leading-hyphen-uri-query-host", "DATABASE_URL=postgres://miniflux:secret@/miniflux?host=-evil.example\n"),
            ("leading-hyphen-kv-host", "DATABASE_URL=user=miniflux password=secret host=-evil.example dbname=miniflux\n"),
        )
        with MinifluxFixture() as fx_inst:
            for label, bad_conf in bad_confs:
                with self.subTest(side="installer", case=label):
                    (fx_inst.root / "commands.jsonl").unlink(missing_ok=True)
                    fx_inst.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    res = fx_inst.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
                    self.assertNotEqual(res.returncode, 0, f"Installer unexpectedly accepted {label}")
                    self.assertEqual([c for c in fx_inst.commands_log() if c[0] == "apt-get"], [])
                    self.assertFalse(fx_inst.lock.exists())

        with MinifluxFixture() as fx_rem:
            self.assertEqual(fx_rem.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            for label, bad_conf in bad_confs:
                with self.subTest(side="remover", case=label):
                    fx_rem.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    rem = fx_rem.run_remove(delete_data=True)
                    self.assertNotEqual(rem.returncode, 0, f"Remover unexpectedly accepted {label}")
                    self.assertIn("miniflux", fx_rem.pg_state()["databases"])
                    self.assertEqual(fx_rem.pg_state()["dropped_databases"], [])
                    self.assertTrue(fx_rem.lock.is_file())

    def test_round6_source_guards_long_psql_opts_wrapped_calls_and_no_early_var_backups(self):
        installer_src = (ROOT / "packages/package/install/installpackage-miniflux").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-miniflux").read_text(encoding="utf-8")

        # Never invoke `env PGPASSWORD=` (secret in argv)
        self.assertNotIn("env PGPASSWORD=", installer_src)
        self.assertNotIn("env PGPASSWORD=", remover_src)

        # Every psql call in both scripts uses --host=/--port=/--username=/--dbname= (no short -h/-p/-U/-d)
        for name, src in (("installer", installer_src), ("remover", remover_src)):
            logical_src = src.replace("\\\n", " ")
            for line in logical_src.splitlines():
                if "psql " in line and not line.lstrip().startswith("#"):
                    self.assertNotRegex(line, r"\s-[hpUd]\s", f"{name} psql uses short option: {line}")

        # Unused /var/backups dropped; /install mkdir moved after pre-mutation refusals (after flock)
        self.assertNotIn("/var/backups", installer_src)
        flock_pos = installer_src.index("flock -n 9")
        self.assertNotIn("mkdir -p /install", installer_src[:flock_pos])

        # Sweep and stage chmods wrapped with print_error
        self.assertIn('Failed to sweep stale ${APP_LABEL} temporary files', installer_src)
        self.assertIn('Failed to set permissions on ${APP_LABEL} staging directory', installer_src)
        self.assertIn('Failed to set permissions on staged ${APP_LABEL} binary', installer_src)

        # Remover sweeps /run/miniflux-seed.* AFTER flock and BEFORE purge_system_user
        rem_flock = remover_src.index("flock -n 9")
        rem_sweep = remover_src.index("sweep_stale_miniflux_seed_dirs ||")
        rem_purge_user = remover_src.index('purge_system_user "miniflux"')
        self.assertLess(rem_flock, rem_sweep)
        self.assertLess(rem_sweep, rem_purge_user)

        # 65536-byte line limit enforced in installer parser, retained-config sync, and remover
        self.assertGreaterEqual(installer_src.count(">= 65536"), 2)
        self.assertGreaterEqual(remover_src.count(">= 65536"), 1)

        # Leading-hyphen host rejected in both scripts
        self.assertIn(r"[A-Za-z0-9][A-Za-z0-9_.-]*", installer_src)
        self.assertIn(r"[A-Za-z0-9][A-Za-z0-9_.-]*", remover_src)
        self.assertNotIn(r'fullmatch(r"[A-Za-z0-9_.-]+", host)', installer_src)
        self.assertNotIn(r'fullmatch(r"[A-Za-z0-9_.-]+", host)', remover_src)

        # Docs accurately state CRLF single trailing \r is accepted
        docs_text = (ROOT / "docs/miniflux.md").read_text(encoding="utf-8")
        self.assertIn("single trailing", docs_text)

    def test_round7_zero_user_schema_resolution_and_non_public_fail_closed(self):
        # 1. Non-public 'users' in $user schema (public.users absent), non-public 'users' shadowing an
        #    empty public.users, and non-public 'users' later in search_path while public.users is absent:
        #    ALL fail closed pre-staging with a clear error message and NO seeding/staging/migration.
        non_public_cases = (
            (
                "user-schema-without-public",
                {
                    "owner": "miniflux",
                    "data": "v1",
                    "search_path": ["miniflux", "public"],
                    "schemas": {
                        "miniflux": {"users_table_exists": True, "users": 2},
                        "public": {"users_table_exists": False, "users": 0},
                    },
                },
                "miniflux",
            ),
            (
                "user-schema-shadowing-empty-public",
                {
                    "owner": "miniflux",
                    "data": "v1",
                    "search_path": ["miniflux", "public"],
                    "schemas": {
                        "miniflux": {"users_table_exists": True, "users": 3},
                        "public": {"users_table_exists": True, "users": 0},
                    },
                },
                "miniflux",
            ),
            (
                "custom-schema-without-public",
                {
                    "owner": "miniflux",
                    "data": "v1",
                    "search_path": ["public", "custom_mf"],
                    "schemas": {
                        "public": {"users_table_exists": False, "users": 0},
                        "custom_mf": {"users_table_exists": True, "users": 1},
                    },
                },
                "custom_mf",
            ),
        )
        for label, db_meta, expected_schema in non_public_cases:
            with self.subTest(case=label), MinifluxFixture() as fx:
                st = fx.pg_state()
                st["databases"]["miniflux"] = db_meta
                st["roles"]["miniflux"] = {"password": "local-secret-password"}
                fx.set_pg_state(st)
                fx.file(
                    "etc/miniflux/miniflux.conf",
                    "# Miniflux configuration (AetherFlow Managed)\n"
                    "LISTEN_ADDR=127.0.0.1:8403\n"
                    "DATABASE_URL=postgres://miniflux:local-secret-password@127.0.0.1:5432/miniflux?sslmode=disable\n"
                    "RUN_MIGRATIONS=1\n",
                )
                res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
                self.assertNotEqual(res.returncode, 0, f"{label} unexpectedly succeeded")
                combined = res.stdout + res.stderr
                self.assertIn("[ERROR]", combined)
                self.assertIn(expected_schema, combined)
                self.assertIn("outside schema 'public'", combined)
                self.assertFalse(fx.lock.exists())
                self.assertFalse(fx.seed_log_file.exists(), "Must not seed admin when users resolves outside public")
                self.assertEqual(list((fx.root / "opt").glob("miniflux.af-backup.*")), [])
                self.assertEqual(fx.pg_state()["migrated_databases"], [])
                self.assertEqual(len(fx.pg_state()["user_check_invocations"]), 1)

        # 2. Post-migrate check also fails closed if -migrate creates 'users' in a non-public schema.
        with MinifluxFixture() as fx:
            st = fx.pg_state()
            st["databases"]["miniflux"] = {
                "owner": "miniflux",
                "data": "empty",
                "search_path": ["miniflux", "public"],
                "schemas": {"public": {"users_table_exists": False, "users": 0}},
            }
            st["roles"]["miniflux"] = {"password": "local-secret-password"}
            fx.set_pg_state(st)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=postgres://miniflux:local-secret-password@127.0.0.1:5432/miniflux?sslmode=disable\n"
                "RUN_MIGRATIONS=1\n",
            )
            res = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.5",
                AF_TEST_PG_ALREADY_INSTALLED="1",
                AF_TEST_MIGRATE_SCHEMA="miniflux",
            )
            self.assertNotEqual(res.returncode, 0)
            combined = res.stdout + res.stderr
            self.assertIn("[ERROR]", combined)
            self.assertIn("outside schema 'public'", combined)
            self.assertFalse(fx.lock.exists())
            self.assertFalse(fx.seed_log_file.exists())
            self.assertEqual(len(fx.pg_state()["user_check_invocations"]), 2)

        # 3. When search_path resolves unqualified 'users' to public.users (even if a shadowed
        #    custom schema later in search_path also has users), populated public.users returns 1
        #    and reinstall succeeds without seeding.
        with MinifluxFixture() as fx:
            st = fx.pg_state()
            st["databases"]["miniflux"] = {
                "owner": "miniflux",
                "data": "v1",
                "search_path": ["public", "archive_schema"],
                "schemas": {
                    "public": {"users_table_exists": True, "users": 1},
                    "archive_schema": {"users_table_exists": True, "users": 0},
                },
            }
            st["roles"]["miniflux"] = {"password": "local-secret-password"}
            fx.set_pg_state(st)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=postgres://miniflux:local-secret-password@127.0.0.1:5432/miniflux?sslmode=disable\n"
                "RUN_MIGRATIONS=1\n",
            )
            res = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.5",
                AF_TEST_PG_ALREADY_INSTALLED="1",
                AF_TEST_MASTER_PASS="",
                AF_CONFIG_PASS="",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(fx.lock.is_file())
            self.assertFalse(fx.seed_log_file.exists())
            self.assertEqual(len(fx.pg_state()["user_check_invocations"]), 2)

    def test_round7_dsn_ipv4_mapped_ipv6_semicolon_query_and_username_regex(self):
        bad_dsns = (
            ("uri-ipv4-mapped-ipv6", "DATABASE_URL=postgres://miniflux:secret@[::ffff:192.0.2.1]:5432/miniflux\n"),
            ("uri-ipv4-mapped-loopback", "DATABASE_URL=postgres://miniflux:secret@[::ffff:127.0.0.1]:5432/miniflux\n"),
            ("uri-ipv4-mapped-hex", "DATABASE_URL=postgres://miniflux:secret@[::ffff:c000:0201]:5432/miniflux\n"),
            ("uri-bracketed-dotted-ipv6", "DATABASE_URL=postgres://miniflux:secret@[64:ff9b::192.0.2.1]:5432/miniflux\n"),
            ("uri-bracketed-ipv4", "DATABASE_URL=postgres://miniflux:secret@[127.0.0.1]:5432/miniflux\n"),
            ("kv-ipv4-mapped-ipv6", "DATABASE_URL=user=miniflux password=secret host=::ffff:192.0.2.1 port=5432 dbname=miniflux\n"),
            ("kv-ipv4-mapped-hex", "DATABASE_URL=user=miniflux password=secret host=::ffff:7f00:1 port=5432 dbname=miniflux\n"),
            ("uri-query-ipv4-mapped", "DATABASE_URL=postgres://miniflux:secret@/miniflux?host=::ffff:192.0.2.1&port=5432\n"),
            ("uri-query-unescaped-semicolon", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux?sslmode=disable;port=5433\n"),
            ("uri-query-semicolon-in-value", "DATABASE_URL=postgres://miniflux:secret@127.0.0.1:5432/miniflux?password=a;b&sslmode=disable\n"),
            ("uri-leading-hyphen-user", "DATABASE_URL=postgres://-miniflux:secret@127.0.0.1:5432/miniflux?sslmode=disable\n"),
            ("uri-leading-dot-user", "DATABASE_URL=postgres://.miniflux:secret@127.0.0.1:5432/miniflux?sslmode=disable\n"),
            ("kv-leading-hyphen-user", "DATABASE_URL=user=-miniflux password=secret host=127.0.0.1 port=5432 dbname=miniflux\n"),
            ("kv-leading-dot-user", "DATABASE_URL=user=.miniflux password=secret host=127.0.0.1 port=5432 dbname=miniflux\n"),
        )
        with MinifluxFixture() as fx_inst:
            for label, bad_conf in bad_dsns:
                with self.subTest(side="installer", case=label):
                    (fx_inst.root / "commands.jsonl").unlink(missing_ok=True)
                    fx_inst.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    res = fx_inst.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_ALREADY_INSTALLED="1")
                    self.assertNotEqual(res.returncode, 0, f"Installer unexpectedly accepted {label}")
                    self.assertEqual([c for c in fx_inst.commands_log() if c[0] == "apt-get"], [])
                    self.assertFalse(fx_inst.lock.exists())

        with MinifluxFixture() as fx_rem:
            self.assertEqual(fx_rem.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            for label, bad_conf in bad_dsns:
                with self.subTest(side="remover", case=label):
                    fx_rem.file("etc/miniflux/miniflux.conf", "# Miniflux configuration (AetherFlow Managed)\n" + bad_conf)
                    rem = fx_rem.run_remove(delete_data=True)
                    self.assertNotEqual(rem.returncode, 0, f"Remover unexpectedly accepted {label}")
                    self.assertIn("miniflux", fx_rem.pg_state()["databases"])
                    self.assertEqual(fx_rem.pg_state()["dropped_databases"], [])
                    self.assertTrue(fx_rem.lock.is_file())

        # Percent-encoded '%3B' in URI query password is accepted (no unescaped ';')
        with MinifluxFixture() as fx:
            st = fx.pg_state()
            st["databases"]["miniflux"] = {"owner": "miniflux", "data": "v1", "users": 1}
            st["roles"]["miniflux"] = {"password": "pw;encoded"}
            fx.set_pg_state(st)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=postgres://miniflux@127.0.0.1:5432/miniflux?password=pw%3Bencoded&sslmode=disable\n"
                "RUN_MIGRATIONS=1\n",
            )
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_TEST_PG_ALREADY_INSTALLED="1")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)
            self.assertEqual(fx.pg_state()["dump_invocations"][0]["pgpassword"], "pw;encoded")

    def test_round7_provenance_written_before_create_role_and_failure_recovery(self):
        # 1. Normal fresh install writes provenance BEFORE CREATE ROLE.
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(fx.pg_state().get("owner_file_existed_before_create_role"))

        # 2. Failure right after CREATE ROLE (CREATE DATABASE fails): rollback drops the newly created
        #    role AND deletes the provenance record so retry starts clean.
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_CREATE_DB_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse(fx.lock.exists())
            pg = fx.pg_state()
            self.assertTrue(pg.get("owner_file_existed_before_create_role"))
            self.assertNotIn("miniflux", pg["roles"])
            self.assertNotIn("miniflux", pg["databases"])
            self.assertEqual(pg["dropped_roles"], ["miniflux"])
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())

        # 3. Failure right after CREATE ROLE when DROP ROLE also fails: provenance record is preserved
        #    so DELETE_DATA=true removepackage-miniflux can clean up the orphaned role and retry succeeds.
        with MinifluxFixture() as fx:
            res = fx.run_install(
                AF_TEST_LATEST_VERSION="2.3.5",
                AF_TEST_PG_CREATE_DB_FAIL="1",
                AF_TEST_PG_DROP_FAIL="1",
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("miniflux", fx.pg_state()["roles"])
            self.assertNotIn("miniflux", fx.pg_state()["databases"])
            self.assertTrue((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file())

            rem = fx.run_remove(delete_data=True)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertNotIn("miniflux", fx.pg_state()["roles"])
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())

            fresh = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(fresh.returncode, 0, fresh.stdout + fresh.stderr)
            self.assertTrue(fx.lock.is_file())

        # 4. Hard crash (SIGKILL) right after CREATE ROLE (before CREATE DATABASE): provenance record
        #    is ALREADY on disk, blocking unmanaged retries and enabling DELETE_DATA=true cleanup!
        with MinifluxFixture() as fx:
            crashed = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_CREATE_DB_SIGKILL="1")
            self.assertNotEqual(crashed.returncode, 0)
            self.assertIn("miniflux", fx.pg_state()["roles"])
            self.assertNotIn("miniflux", fx.pg_state()["databases"])
            self.assertTrue((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").is_file())

            # No manual backup cleanup: the documented "remove, then reinstall" recovery must work alone.
            rem = fx.run_remove(delete_data=True)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertNotIn("miniflux", fx.pg_state()["roles"])
            self.assertFalse((fx.root / "opt/AetherFlow/logs/miniflux_database_owner.json").exists())

            fresh = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(fresh.returncode, 0, fresh.stdout + fresh.stderr)
            self.assertTrue(fx.lock.is_file())

    def test_round7b_committed_but_failed_create_is_claimed_only_when_provably_ours(self):
        owner_file = "opt/AetherFlow/logs/miniflux_database_owner.json"
        # 1. CREATE ROLE committed server-side but psql exits non-zero (dropped connection): rollback
        #    proves ownership via our fresh SCRAM verifier, drops the role and the provenance record.
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_CREATE_ROLE_COMMIT_THEN_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            pg = fx.pg_state()
            self.assertIn("role", pg.get("provenance_queries", []))
            self.assertNotIn("miniflux", pg["roles"])
            self.assertEqual(pg["dropped_roles"], ["miniflux"])
            self.assertFalse((fx.root / owner_file).exists())
            self.assertNotIn("SCRAM-SHA-256", res.stdout + res.stderr)
            log_path = fx.root / "var/log/aetherflow/install-miniflux.log"
            if log_path.is_file():
                self.assertNotIn("SCRAM-SHA-256", log_path.read_text(errors="replace"))
            fresh = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(fresh.returncode, 0, fresh.stdout + fresh.stderr)

        # 2. CREATE DATABASE committed but psql exits non-zero: the database owned by our fresh role is
        #    claimed and dropped together with the role.
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_CREATE_DB_COMMIT_THEN_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            pg = fx.pg_state()
            self.assertIn("database", pg.get("provenance_queries", []))
            self.assertNotIn("miniflux", pg["databases"])
            self.assertNotIn("miniflux", pg["roles"])
            self.assertEqual(pg["dropped_databases"], ["miniflux"])
            self.assertFalse((fx.root / owner_file).exists())

        # 3. A role that appeared between the absence check and CREATE ROLE (foreign verifier) is
        #    never claimed or dropped.
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_PG_CREATE_ROLE_FOREIGN_RACE="1")
            self.assertNotEqual(res.returncode, 0)
            pg = fx.pg_state()
            self.assertIn("role", pg.get("provenance_queries", []))
            self.assertIn("miniflux", pg["roles"])
            self.assertEqual(pg["dropped_roles"], [])

    def test_round7_line_65535_accepted_sweep_warning_and_explicit_error_paths(self):
        # 1. 65535-byte config line (1 byte below Go bufio.Scanner 65536 limit) is ACCEPTED on both
        #    installer (parser + retained sync) and remover.
        with MinifluxFixture() as fx:
            st = fx.pg_state()
            st["databases"]["miniflux"] = {"owner": "miniflux", "data": "v1", "users": 1}
            st["roles"]["miniflux"] = {"password": "local-secret-password"}
            fx.set_pg_state(st)
            max_ok_comment = "# " + ("a" * 65533) + "\n"
            self.assertEqual(len(max_ok_comment.rstrip("\n").encode("utf-8")), 65535)
            fx.file(
                "etc/miniflux/miniflux.conf",
                "# Miniflux configuration (AetherFlow Managed)\n"
                + max_ok_comment
                + "LISTEN_ADDR=127.0.0.1:8403\n"
                "DATABASE_URL=postgres://miniflux:local-secret-password@127.0.0.1:5432/miniflux?sslmode=disable\n"
                "RUN_MIGRATIONS=1\n",
            )
            upd = fx.run_install(action="update", AF_TARGET_VERSION="2.3.6", AF_TEST_PG_ALREADY_INSTALLED="1")
            self.assertEqual(upd.returncode, 0, upd.stdout + upd.stderr)

            owner_record = {
                "format": 1,
                "application": "miniflux",
                "backend": "postgres",
                "database": "miniflux",
                "host": "127.0.0.1",
                "port": "5432",
                "username": "miniflux",
                "password_sha256": hashlib.sha256(b"local-secret-password").hexdigest(),
            }
            logs_dir = fx.root / "opt/AetherFlow/logs"
            logs_dir.mkdir(parents=True, exist_ok=True)
            logs_dir.chmod(0o700)
            owner_file = logs_dir / "miniflux_database_owner.json"
            owner_file.write_text(json.dumps(owner_record, sort_keys=True) + "\n", encoding="utf-8")
            owner_file.chmod(0o600)
            rem = fx.run_remove(delete_data=True)
            self.assertEqual(rem.returncode, 0, rem.stdout + rem.stderr)
            self.assertNotIn("miniflux", fx.pg_state()["databases"])

        # 2. Installer sweep warns on stderr when a matching /run/miniflux-seed.* directory survives rmdir.
        with MinifluxFixture() as fx:
            surviving_dir = fx.root / "run/miniflux-seed.survives01"
            surviving_dir.mkdir(parents=True, exist_ok=True)
            (surviving_dir / "seed.conf").write_text("ADMIN_PASSWORD=leaked\n", encoding="utf-8")
            (surviving_dir / "nested").mkdir()
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((surviving_dir / "seed.conf").exists())
            self.assertTrue(surviving_dir.is_dir())
            self.assertIn("WARNING: Stale Miniflux seed directory survived sweep", res.stderr)

        # 3. openssl rand failure prints explicit error (not silent exit).
        with MinifluxFixture() as fx:
            res = fx.run_install(AF_TEST_LATEST_VERSION="2.3.5", AF_TEST_OPENSSL_RAND_FAIL="1")
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("[ERROR]", res.stdout + res.stderr)
            self.assertIn("Failed to generate a valid PostgreSQL password", res.stdout + res.stderr)
            self.assertFalse(fx.lock.exists())

        # 4. Remover systemctl daemon-reload failure removes lock AND prints explicit recovery message.
        with MinifluxFixture() as fx:
            self.assertEqual(fx.run_install(AF_TEST_LATEST_VERSION="2.3.5").returncode, 0)
            rem = fx.run_remove(delete_data=False, AF_TEST_DAEMON_RELOAD_FAIL="1")
            self.assertNotEqual(rem.returncode, 0)
            combined = rem.stdout + rem.stderr
            self.assertIn("[ERROR]", combined)
            self.assertIn("systemctl daemon-reload", combined)
            self.assertFalse(fx.lock.exists(), "Remover must clear package lock even if final daemon-reload fails")

    def test_round7_source_guards_release_meta_var_env_pgpassword_regex_hup_and_username_regex(self):
        installer_src = (ROOT / "packages/package/install/installpackage-miniflux").read_text(encoding="utf-8")
        remover_src = (ROOT / "packages/package/remove/removepackage-miniflux").read_text(encoding="utf-8")

        # Shared reserved RELEASE_JSON_FILE is never used in installpackage-miniflux
        self.assertNotIn("RELEASE_JSON_FILE", installer_src)
        self.assertIn("MF_RELEASE_META_FILE", installer_src)

        # Regex guard catching ANY `env ... PGPASSWORD=` spelling across both scripts
        env_pgpass_re = re.compile(r"(?:^|[\s;|&(])(?:/usr/bin/|/bin/)?env\b[^;\n|&]*\bPGPASSWORD=")
        for name, src in (("installer", installer_src), ("remover", remover_src)):
            logical_src = src.replace("\\\n", " ")
            for line in logical_src.splitlines():
                if line.lstrip().startswith("#"):
                    continue
                self.assertNotRegex(line, env_pgpass_re, f"{name} invokes env with PGPASSWORD=: {line}")

        # Username regex rejects leading '-' / '.' in both scripts
        self.assertNotIn(r'fullmatch(r"[A-Za-z0-9_.-]+", username)', installer_src)
        self.assertNotIn(r'fullmatch(r"[A-Za-z0-9_.-]+", username)', remover_src)
        self.assertGreaterEqual(installer_src.count(r"[A-Za-z0-9_][A-Za-z0-9_.-]*"), 2)
        self.assertGreaterEqual(remover_src.count(r"[A-Za-z0-9_][A-Za-z0-9_.-]*"), 1)

        # HUP trap installed inside admin seed block and restored afterwards
        self.assertIn("trap 'cleanup_admin_seed_artifacts; exit 129' HUP", installer_src)
        self.assertIn('_prev_hup_trap="$(trap -p HUP)"', installer_src)
        self.assertIn("restore_admin_seed_signal_traps", installer_src)

        # Provenance write occurs before CREATE ROLE
        self.assertLess(
            installer_src.index('write_miniflux_database_ownership "$DB_OWNER_FILE"'),
            installer_src.index("CREATE ROLE miniflux LOGIN PASSWORD"),
        )


class MinifluxCatalogLifecycleContract(unittest.TestCase):
    """Shared catalog lifecycle contract (install, update, reinstall, remove, retained reinstall, purge)."""

    def test_catalog_lifecycle_contract(self):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        matrix.CatalogLifecycleMatrix.assert_catalog_package_lifecycle(self, "miniflux")

    def verify_active_state(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_active_state(self, *args, **kwargs)

    def verify_version_receipts_removed(self, *args, **kwargs):
        import test_marketplace_catalog_lifecycle_matrix as matrix

        return matrix.CatalogLifecycleMatrix.verify_version_receipts_removed(self, *args, **kwargs)


if __name__ == "__main__":
    unittest.main()
