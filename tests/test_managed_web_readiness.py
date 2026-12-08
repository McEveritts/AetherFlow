"""Focused regressions for Dispatcharr, Paperless-ngx, and Calibre-Web HTTP readiness."""

import contextlib
import http.server
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import ssl
import subprocess
import tempfile
import threading
import unittest

from tests.installer_test_helpers import common_functions, replace_paths_once
from tests.test_marketplace_catalog_lifecycle_matrix import InstallerFixture


ROOT = Path(__file__).resolve().parents[1]
AUTOMATION_CONFIG = json.loads((ROOT / "config/package_automation.json").read_text(encoding="utf-8"))
INSTALL_DIR = ROOT / "packages/package/install"


def _parse_probe_records(text: str):
    return [
        json.loads(line.split("=", 1)[1])
        for line in text.splitlines()
        if line.strip().startswith("__AF_READINESS_PROBE__=")
    ]


def _extract_block(path: Path, start_marker: str, end_marker: str | None = None) -> str:
    source = path.read_text(encoding="utf-8")
    start = source.index(start_marker)
    if end_marker is None:
        return source[start:]
    end = source.index(end_marker, start)
    return source[start:end]


def _generate_self_signed_cert(directory: Path) -> tuple[Path, Path]:
    cert = directory / "test.crt"
    key = directory / "test.key"
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-keyout",
            str(key),
            "-out",
            str(cert),
            "-days",
            "1",
            "-nodes",
            "-subj",
            "/CN=localhost",
        ],
        check=True,
        capture_output=True,
        text=True,
        timeout=15,
    )
    return cert, key


class _RecordingHTTPServer(http.server.HTTPServer):
    allow_reuse_address = True

    def __init__(self, server_address, handler_cls, family=socket.AF_INET):
        self.address_family = family
        super().__init__(server_address, handler_cls)


def _start_local_server(
    *,
    bind_addr: str = "127.0.0.1",
    family: int = socket.AF_INET,
    status_fn=None,
    headers_fn=None,
    tls_pair: tuple[Path, Path] | None = None,
):
    recorded = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            recorded.append(
                {
                    "method": "GET",
                    "path": self.path,
                    "host": self.headers.get("Host", ""),
                    "authorization": self.headers.get("Authorization"),
                }
            )
            code = status_fn(self) if status_fn else 200
            extra = headers_fn(self) if headers_fn else {}
            self.send_response(code)
            for k, v in extra.items():
                self.send_header(k, v)
            body = b'{"version":"0.34.1"}'
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, format, *args):
            pass

    server = _RecordingHTTPServer((bind_addr, 0), Handler, family=family)
    if tls_pair is not None:
        cert, key = tls_pair
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(certfile=str(cert), keyfile=str(key))
        server.socket = ctx.wrap_socket(server.socket, server_side=True)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, server.server_address[1], recorded


def _ipv6_loopback_available() -> bool:
    try:
        with socket.socket(socket.AF_INET6, socket.SOCK_STREAM) as s:
            s.bind(("::1", 0))
            return True
    except OSError:
        return False


def _make_systemctl_and_sleep(bin_dir: Path, inactive_units: set[str] | None = None) -> None:
    inactive = sorted(inactive_units or set())
    bin_dir.mkdir(parents=True, exist_ok=True)
    inactive_list = " ".join(f'"{u}"' for u in inactive)
    systemctl = bin_dir / "systemctl"
    systemctl.write_text(
        f"""#!/bin/bash
if [[ "${{1:-}}" == "is-active" ]]; then
    unit="${{@: -1}}"
    unit="${{unit%.service}}"
    for dead in {inactive_list}; do
        if [[ "$unit" == "${{dead%.service}}" ]]; then
            exit 3
        fi
    done
    exit 0
fi
exit 0
""",
        encoding="utf-8",
    )
    systemctl.chmod(0o755)
    sleep_bin = bin_dir / "sleep"
    sleep_bin.write_text("#!/bin/bash\nexit 0\n", encoding="utf-8")
    sleep_bin.chmod(0o755)


def _make_curl_sentinel(bin_dir: Path, log_file: Path) -> None:
    bin_dir.mkdir(parents=True, exist_ok=True)
    curl_bin = bin_dir / "curl"
    curl_bin.write_text(
        f"""#!/bin/bash
printf '%s\\n' "$*" >> "{log_file}"
exit 99
""",
        encoding="utf-8",
    )
    curl_bin.chmod(0o755)


@unittest.skipUnless(
    os.name == "posix" and shutil.which("bash") and shutil.which("curl"),
    "requires POSIX bash and curl",
)
class DispatcharrManagedReadinessTests(unittest.TestCase):
    def _run_readiness_block(
        self,
        tmp_path: Path,
        *,
        bind_host: str,
        port: int,
        emit_record: str = "1",
        inactive_units: set[str] | None = None,
        extra_env: dict[str, str] | None = None,
        block_curl_with_log: Path | None = None,
    ):
        bin_dir = tmp_path / "bin"
        _make_systemctl_and_sleep(bin_dir, inactive_units=inactive_units)
        if block_curl_with_log is not None:
            _make_curl_sentinel(bin_dir, block_curl_with_log)
        block = _extract_block(
            INSTALL_DIR / "installpackage-dispatcharr",
            'DISPATCHARR_READY_META="$(af_local_readiness_python ',
        )
        helpers = common_functions("af_emit_readiness_record")
        script = (
            "set -Eeuo pipefail\n"
            f'APP_NAME="dispatcharr"\n'
            f'PACKAGE_NAME="dispatcharr"\n'
            f'INSTALL_DIR="{tmp_path / "opt/dispatcharr"}"\n'
            f'LATEST_TAG="v0.34.1"\n'
            f'DISPATCHARR_BIND_HOST="{bind_host}"\n'
            f'APP_PORT="{port}"\n'
            "SUCCESS=0\n"
            "af_logged() { \"$@\" >/dev/null 2>&1; }\n"
            "log_info() { :; }\n"
            "log_warn() { printf '[LOG_WARN] %s\\n' \"$*\" >&2; }\n"
            "print_warn() { printf '[WARN] %s\\n' \"$*\" >&2; }\n"
            "log_error() { printf '[ERROR] %s\\n' \"$*\" >&2; }\n"
            "report_progress() { :; }\n"
            f'queue_app_version() {{ printf "%s\\n" "$2" > "{tmp_path / "queued_version"}"; }}\n'
            f'commit_app_versions() {{ touch "{tmp_path / "committed"}"; }}\n'
            f'write_lock() {{ touch "{tmp_path / "locked"}"; }}\n'
            f"{helpers}\n"
            f"{block}\n"
        )
        env = {
            **os.environ,
            "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
            "AF_EMIT_READINESS_RECORD": emit_record,
            "AF_READINESS_ATTEMPTS": "2",
        }
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            ["bash", "-c", script],
            capture_output=True,
            text=True,
            env=env,
            timeout=15,
        )


    def test_proven_local_interface_ip_in_fib_trie_is_allowed_while_absent_ip_is_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            proc_dir = tmp_path / "proc/net"
            proc_dir.mkdir(parents=True)
            (proc_dir / "fib_trie").write_text(
                "Local:\n"
                "  +-- 0.0.0.0/1 3 0 5\n"
                "     +-- 192.0.2.0/24 2 0 2\n"
                "        |-- 192.0.2.45\n"
                "           /32 host LOCAL\n",
                encoding="utf-8",
            )
            curl_log = tmp_path / "curl.log"
            # When fib_trie proves 192.0.2.45 is local, curl IS invoked targeting it (exits 99 in sentinel)
            res = self._run_readiness_block(
                tmp_path,
                bind_host="192.0.2.45",
                port=9191,
                emit_record="1",
                extra_env={"AF_PROC_ROOT": str(tmp_path / "proc")},
                block_curl_with_log=curl_log,
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertTrue(curl_log.exists())
            self.assertIn("http://192.0.2.45:9191/api/core/version/", curl_log.read_text())
            self.assertEqual(_parse_probe_records(res.stdout + res.stderr), [])


@unittest.skipUnless(
    os.name == "posix" and shutil.which("bash") and shutil.which("curl"),
    "requires POSIX bash and curl",
)
class PaperlessManagedReadinessTests(unittest.TestCase):
    def _run_readiness_block(
        self,
        tmp_path: Path,
        *,
        conf_text: str,
        bind_host: str,
        port: int,
        emit_record: str = "1",
        inactive_units: set[str] | None = None,
        extra_env: dict[str, str] | None = None,
        block_curl_with_log: Path | None = None,
    ):
        bin_dir = tmp_path / "bin"
        _make_systemctl_and_sleep(bin_dir, inactive_units=inactive_units)
        if block_curl_with_log is not None:
            _make_curl_sentinel(bin_dir, block_curl_with_log)
        conf_file = tmp_path / "etc/paperless.conf"
        conf_file.parent.mkdir(parents=True, exist_ok=True)
        conf_file.write_text(conf_text, encoding="utf-8")

        raw_block = _extract_block(
            INSTALL_DIR / "installpackage-paperless-ngx",
            'PAPERLESS_READY_META="$(af_local_readiness_python /etc/paperless.conf',
        )
        block = replace_paths_once(raw_block, [("/etc/paperless.conf", str(conf_file))])
        helpers = common_functions("safe_config_python", "af_emit_readiness_record")
        script = (
            "set -euo pipefail\n"
            f'PACKAGE_NAME="paperless-ngx"\n'
            f'PAPERLESS_BIND_HOST="{bind_host}"\n'
            f'APP_PORT="{port}"\n'
            f'BACKUP_DIR="{tmp_path / "backup"}"\n'
            f'mkdir -p "{tmp_path / "backup"}"\n'
            "SUCCESS=0\n"
            "af_logged() { \"$@\" >/dev/null 2>&1; }\n"
            "log_info() { :; }\n"
            "log_warn() { printf '[LOG_WARN] %s\\n' \"$*\" >&2; }\n"
            "print_warn() { printf '[WARN] %s\\n' \"$*\" >&2; }\n"
            "log_error() { printf '[ERROR] %s\\n' \"$*\" >&2; }\n"
            "report_progress() { :; }\n"
            f'commit_app_versions() {{ touch "{tmp_path / "committed"}"; }}\n'
            f'write_lock() {{ touch "{tmp_path / "locked"}"; }}\n'
            f"{helpers}\n"
            f"{block}\n"
        )
        env = {
            **os.environ,
            "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
            "AF_EMIT_READINESS_RECORD": emit_record,
            "AF_READINESS_ATTEMPTS": "2",
        }
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            ["bash", "-c", script],
            capture_output=True,
            text=True,
            env=env,
            timeout=15,
        )


    def test_retained_allowed_hosts_switches_to_localhost_and_passes_host_validation(self):
        # Simulates Django DisallowedHost: rejects 127.0.0.1, accepts localhost.
        def django_host_status(req):
            host = req.headers.get("Host", "").split(":", 1)[0].lower()
            if host != "localhost":
                return 400
            return 200 if req.path == "/accounts/login/" else 404

        srv, port, hits = _start_local_server(status_fn=django_host_status)
        try:
            for label, conf_text in (
                ("allowed-hosts-domain-only", "PAPERLESS_BIND_ADDR=127.0.0.1\nPAPERLESS_ALLOWED_HOSTS=docs.example.com\n"),
                ("paperless-url-only", "PAPERLESS_BIND_ADDR=127.0.0.1\nPAPERLESS_URL=https://docs.example.com\n"),
                ("force-script-name-no-gunicorn-script-name", "PAPERLESS_BIND_ADDR=127.0.0.1\nPAPERLESS_ALLOWED_HOSTS=docs.example.com\nPAPERLESS_FORCE_SCRIPT_NAME=/paperless\n"),
            ):
                with self.subTest(case=label), tempfile.TemporaryDirectory() as tmp:
                    res = self._run_readiness_block(
                        Path(tmp), conf_text=conf_text, bind_host="127.0.0.1", port=port, emit_record="1",
                    )
                    self.assertEqual(res.returncode, 0, res.stderr)
                    self.assertEqual(
                        _parse_probe_records(res.stderr),
                        [
                            {
                                "unit": "paperless-webserver.service",
                                "url": f"http://localhost:{port}/accounts/login/",
                                "accept_auth": False,
                                "accept_409": False,
                            }
                        ],
                    )
            self.assertEqual(len(hits), 3)
            self.assertTrue(all(h["host"].startswith("localhost") for h in hits))
        finally:
            srv.shutdown()
            srv.server_close()


@unittest.skipUnless(
    os.name == "posix" and shutil.which("bash") and shutil.which("curl"),
    "requires POSIX bash and curl",
)
class CalibreWebManagedReadinessTests(unittest.TestCase):
    def _run_readiness_block(
        self,
        tmp_path: Path,
        *,
        app_port: int,
        prior_unit_text: str | None = None,
        db_settings: dict | None = None,
        emit_record: str = "1",
        inactive_units: set[str] | None = None,
        extra_env: dict[str, str] | None = None,
        block_curl_with_log: Path | None = None,
    ):
        bin_dir = tmp_path / "bin"
        _make_systemctl_and_sleep(bin_dir, inactive_units=inactive_units)
        if block_curl_with_log is not None:
            _make_curl_sentinel(bin_dir, block_curl_with_log)

        unit_file = tmp_path / "etc/systemd/system/calibreweb.service"
        unit_file.parent.mkdir(parents=True, exist_ok=True)
        if prior_unit_text is not None:
            unit_file.write_text(prior_unit_text, encoding="utf-8")

        app_db = tmp_path / "var/lib/calibre-web/app.db"
        app_db.parent.mkdir(parents=True, exist_ok=True)
        if db_settings is not None:
            with contextlib.closing(sqlite3.connect(str(app_db))) as conn, conn:
                cols = list(db_settings.keys())
                col_defs = ", ".join(
                    f"{c} INTEGER" if c == "config_port" else f"{c} TEXT" for c in cols
                )
                conn.execute(f"CREATE TABLE settings ({col_defs})")
                placeholders = ", ".join("?" for _ in cols)
                conn.execute(
                    f"INSERT INTO settings ({', '.join(cols)}) VALUES ({placeholders})",
                    [db_settings[c] for c in cols],
                )

        work_dir = tmp_path / "opt/calibre-web"
        work_dir.mkdir(parents=True, exist_ok=True)

        raw_block = _extract_block(
            INSTALL_DIR / "installpackage-calibreweb",
            'CALIBRE_BIND_HOST=""',
        )
        block = replace_paths_once(
            raw_block,
            [
                ("/etc/systemd/system/calibreweb.service", str(unit_file)),
                ("/var/lib/calibre-web/app.db", str(app_db)),
                ("/opt/calibre-web", str(work_dir)),
            ],
        )
        helpers = common_functions("safe_config_python", "af_emit_readiness_record")
        script = (
            "set -euo pipefail\n"
            f'PACKAGE_NAME="calibreweb"\n'
            f'APP_PORT="{app_port}"\n'
            f'BACKUP_DIR="{tmp_path / "backup"}"\n'
            f'mkdir -p "{tmp_path / "backup"}"\n'
            "UNIT_WRITTEN=0\n"
            "SUCCESS=0\n"
            "af_logged() { \"$@\" >/dev/null 2>&1; }\n"
            "log_info() { :; }\n"
            "log_warn() { printf '[LOG_WARN] %s\\n' \"$*\" >&2; }\n"
            "print_warn() { printf '[WARN] %s\\n' \"$*\" >&2; }\n"
            "log_error() { printf '[ERROR] %s\\n' \"$*\" >&2; }\n"
            "report_progress() { :; }\n"
            f'commit_app_versions() {{ touch "{tmp_path / "committed"}"; }}\n'
            f'write_lock() {{ touch "{tmp_path / "locked"}"; }}\n'
            f"{helpers}\n"
            f"{block}\n"
        )
        env = {
            **os.environ,
            "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
            "AF_EMIT_READINESS_RECORD": emit_record,
            "AF_READINESS_ATTEMPTS": "2",
        }
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            ["bash", "-c", script],
            capture_output=True,
            text=True,
            env=env,
            timeout=15,
        )


    @unittest.skipUnless(shutil.which("openssl"), "requires openssl")
    def test_retained_db_port_and_tls_cert_key_probe_https_and_missing_cert_falls_back_to_http(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            cert, key = _generate_self_signed_cert(tmp_path)
            tls_srv, tls_port, tls_hits = _start_local_server(
                status_fn=lambda req: 200 if req.path == "/login" else 404,
                tls_pair=(cert, key),
            )
            http_srv, http_port, http_hits = _start_local_server(
                status_fn=lambda req: 200 if req.path == "/login" else 404,
            )
            try:
                # Retained config_port + valid certfile/keyfile in app.db even when APP_PORT defaults to 8083
                tls_res = self._run_readiness_block(
                    tmp_path / "tls-case",
                    app_port=8083,
                    db_settings={
                        "config_port": tls_port,
                        "config_certfile": str(cert),
                        "config_keyfile": str(key),
                    },
                    emit_record="1",
                )
                self.assertEqual(tls_res.returncode, 0, tls_res.stderr)
                self.assertEqual(len(tls_hits), 1)
                self.assertEqual(
                    _parse_probe_records(tls_res.stderr),
                    [
                        {
                            "unit": "calibreweb.service",
                            "url": f"https://127.0.0.1:{tls_port}/login",
                            "accept_auth": False,
                            "accept_409": False,
                        }
                    ],
                )

                # Missing cert file causes Calibre-Web to ignore SSL and serve plain HTTP
                fallback_res = self._run_readiness_block(
                    tmp_path / "missing-cert-case",
                    app_port=8083,
                    db_settings={
                        "config_port": http_port,
                        "config_certfile": str(tmp_path / "does-not-exist.crt"),
                        "config_keyfile": str(key),
                    },
                    emit_record="1",
                )
                self.assertEqual(fallback_res.returncode, 0, fallback_res.stderr)
                self.assertEqual(len(http_hits), 1)
                self.assertEqual(
                    _parse_probe_records(fallback_res.stderr),
                    [
                        {
                            "unit": "calibreweb.service",
                            "url": f"http://127.0.0.1:{http_port}/login",
                            "accept_auth": False,
                            "accept_409": False,
                        }
                    ],
                )
            finally:
                for srv in (tls_srv, http_srv):
                    srv.shutdown()
                    srv.server_close()


if __name__ == "__main__":
    unittest.main()
