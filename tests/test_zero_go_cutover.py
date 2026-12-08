import hashlib
import hmac
import io
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
import yaml

try:
    import tomllib
except ModuleNotFoundError:  # Python < 3.11 (e.g. Ubuntu 22.04 Python 3.10)
    tomllib = None  # type: ignore[assignment]

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions, read_common_sh_source, replace_paths_once

ROOT = Path(__file__).resolve().parent.parent


def _resolve_openable_tmp_root() -> str:
    cand = Path(tempfile.gettempdir()).resolve()
    if all(os.access(p, os.R_OK | os.X_OK) for p in (cand, *cand.parents)):
        return str(cand)
    if Path("/tmp").is_dir() and os.access("/tmp", os.R_OK | os.W_OK | os.X_OK):
        return str(Path("/tmp").resolve())
    return str(cand)


RESOLVED_TMP_ROOT = _resolve_openable_tmp_root()


def _extract_router_routes(code: str) -> list[tuple[str, list[str]]]:
    out: list[tuple[str, list[str]]] = []
    idx = 0
    while True:
        pos = code.find(".route(", idx)
        if pos == -1:
            break
        depth = 0
        end = pos + 6
        in_str = False
        while end < len(code):
            ch = code[end]
            if ch == '"' and code[end - 1] != "\\":
                in_str = not in_str
            elif not in_str:
                if ch == "(":
                    depth += 1
                elif ch == ")":
                    depth -= 1
                    if depth == 0:
                        end += 1
                        break
            end += 1
        call = code[pos:end]
        idx = end
        m_path = re.search(
            r'\.route\(\s*(?:"([^"]+)"|crate::streaming_portability::([A-Z_]+))\s*,',
            call,
        )
        if not m_path:
            continue
        if m_path.group(1):
            p = m_path.group(1)
        else:
            const_map = {
                "EXPORT_ROUTE": "/streaming/portability/export",
                "PREVIEW_ROUTE": "/streaming/portability/preview",
                "RESTORE_ROUTE": "/streaming/portability/restore",
            }
            p = const_map[m_path.group(2)]
        methods = sorted(set(re.findall(r"\b(get|post|put|delete|patch|head)\s*\(", call)))
        out.append((p, methods))
    return out


def _parse_gitleaks_toml_fallback(raw: str) -> dict:
    """Minimal TOML subset parser for .gitleaks.toml so Python 3.10 (no stdlib tomllib) runs cleanly."""

    def decode_str(token: str) -> str:
        token = token.strip()
        if token.startswith("'''") and token.endswith("'''"):
            body = token[3:-3]
            return body[1:] if body.startswith("\n") else body
        if token.startswith('"""') and token.endswith('"""'):
            body = token[3:-3]
            return body[1:] if body.startswith("\n") else body
        if token.startswith("'") and token.endswith("'"):
            return token[1:-1]
        if token.startswith('"') and token.endswith('"'):
            return json.loads(token)
        if token == "true":
            return True  # type: ignore[return-value]
        if token == "false":
            return False  # type: ignore[return-value]
        raise ValueError(f"Unsupported TOML scalar in .gitleaks.toml: {token!r}")

    def parse_array(expr: str) -> list[str]:
        inner = expr.strip()[1:-1]
        items: list[str] = []
        token_re = re.compile(r"'''[\s\S]*?'''|\"\"\"[\s\S]*?\"\"\"|'[^']*'|\"(?:\\.|[^\"\\])*\"")
        for m in token_re.finditer(inner):
            items.append(decode_str(m.group(0)))
        return items

    root_doc: dict = {}
    current_target: dict = root_doc
    lines = raw.splitlines()
    i = 0
    while i < len(lines):
        stripped = lines[i].strip()
        i += 1
        if not stripped or stripped.startswith("#"):
            continue
        if stripped == "[[rules]]":
            rule: dict = {}
            root_doc.setdefault("rules", []).append(rule)
            current_target = rule
            continue
        if stripped == "[[rules.allowlists]]":
            allow: dict = {}
            root_doc["rules"][-1].setdefault("allowlists", []).append(allow)
            current_target = allow
            continue
        if stripped.startswith("[") and stripped.endswith("]") and not stripped.startswith("[["):
            section = stripped[1:-1].strip()
            current_target = root_doc.setdefault(section, {})
            continue
        if "=" in stripped:
            key, val = stripped.split("=", 1)
            key = key.strip()
            val = val.strip()
            if val.startswith("["):
                while not val.rstrip().endswith("]") and i < len(lines):
                    line_part = lines[i].strip()
                    i += 1
                    if line_part and not line_part.startswith("#"):
                        val += "\n" + line_part
                current_target[key] = parse_array(val)
            else:
                current_target[key] = decode_str(val)
    return root_doc


class TestZeroGoCutoverInvariants(unittest.TestCase):
    """Verify AetherFlow Zero-Go cutover invariants across repo, CI workflows, OpenAPI, and scripts."""


    def test_af_certbot_sync_v4_sqlite_and_hosts_reconcile(self) -> None:
        import sqlite3

        with tempfile.TemporaryDirectory(prefix="af-certbot-cutover-", dir=RESOLVED_TMP_ROOT) as tmp:
            root = Path(tmp)
            for rel in ("bin", "etc", "install", "run/aetherflow", "var/lib/aetherflow", "etc/aetherflow"):
                (root / rel).mkdir(parents=True, exist_ok=True)
            (root / "run/aetherflow").chmod(0o750)
            stat_wrapper = root / "bin/stat"
            stat_wrapper.write_text(
                "#!/bin/sh\n"
                'if [ "${1:-}" = "-c" ] && [ "${2:-}" = "%u" ]; then echo 0; exit 0; fi\n'
                'if [ "${1:-}" = "-Lc" ] && [ "${2:-}" = "%a %U:%G" ]; then echo "660 root:aetherflow"; exit 0; fi\n'
                'exec /usr/bin/stat "$@"\n',
                encoding="utf-8",
            )
            stat_wrapper.chmod(0o755)
            (root / "etc/hosts").write_text("127.0.0.1\tlocalhost\n", encoding="utf-8")
            (root / "install/.librespeed.lock").write_text("installed\n", encoding="utf-8")
            (root / "install/.core.lock").write_text("installed\n", encoding="utf-8")

            db_path = root / "var/lib/aetherflow/aetherflow.sqlite"
            conn = sqlite3.connect(db_path)
            conn.execute("CREATE TABLE settings (id INTEGER PRIMARY KEY, base_domain TEXT)")
            conn.execute("INSERT INTO settings (id, base_domain) VALUES (1, 'box.example.com')")
            conn.commit()
            conn.close()

            src = (ROOT / "packages/system/af-certbot-sync").read_text(encoding="utf-8")
            rebased = replace_paths_once(
                src,
                [(pfx, str(root) + pfx) for pfx in ("/opt", "/etc/", "/run/", "/var/", "/install", "/srv/")],
            )
            script = root / "af-certbot-sync.sh"
            script.write_text(rebased, encoding="utf-8")
            script.chmod(0o755)

            # Without certbot in PATH, /etc/hosts internal DNS block must still be reconciled cleanly
            res = subprocess.run(
                ["bash", str(script)],
                env={**os.environ, "PATH": f"{root}/bin:/usr/bin:/bin"},
                capture_output=True,
                text=True,
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            hosts_after = (root / "etc/hosts").read_text(encoding="utf-8")
            self.assertIn("aetherflow.aether.local", hosts_after)
            self.assertIn("librespeed.aether.local", hosts_after)
            self.assertNotIn("core.aether.local", hosts_after)

    def test_af_certbot_sync_triggers_runner_resync_tls_when_pending_or_expanded(self) -> None:
        import socket
        import sqlite3
        import threading

        tmp_parent = (
            RESOLVED_TMP_ROOT
            if len(f"{RESOLVED_TMP_ROOT}/af-cb-12345678/run/aetherflow/runner.sock") < 95
            else "/tmp"
        )
        with tempfile.TemporaryDirectory(prefix="af-cb-", dir=tmp_parent) as tmp:
            root = Path(tmp)
            for rel in (
                "bin",
                "etc/aetherflow",
                "etc/apache2/sites-available",
                "etc/apache2/sites-enabled",
                "etc/letsencrypt/live/box.example.com",
                "install",
                "run/aetherflow",
                "var/lib/aetherflow",
                "var/www/aetherflow-default",
            ):
                (root / rel).mkdir(parents=True, exist_ok=True)
            (root / "run/aetherflow").chmod(0o750)
            (root / "etc/hosts").write_text("127.0.0.1\tlocalhost\n", encoding="utf-8")

            stat_wrapper = root / "bin/stat"
            stat_wrapper.write_text(
                "#!/bin/sh\n"
                'if [ "${1:-}" = "-c" ] && [ "${2:-}" = "%u" ]; then echo 0; exit 0; fi\n'
                'if [ "${1:-}" = "-Lc" ] && [ "${2:-}" = "%a %U:%G" ]; then echo "660 root:aetherflow"; exit 0; fi\n'
                'exec /usr/bin/stat "$@"\n',
                encoding="utf-8",
            )
            stat_wrapper.chmod(0o755)

            certbot_log = root / "certbot.jsonl"
            mock_certbot = root / "bin/certbot"
            mock_certbot.write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, pathlib, sys\n"
                "with pathlib.Path(os.environ['CERTBOT_LOG']).open('a', encoding='utf-8') as fh:\n"
                "    fh.write(json.dumps(sys.argv[1:]) + '\\n')\n"
                "sys.exit(0)\n",
                encoding="utf-8",
            )
            mock_certbot.chmod(0o755)

            mock_systemctl = root / "bin/systemctl"
            mock_systemctl.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            mock_systemctl.chmod(0o755)

            mock_dig = root / "bin/dig"
            mock_dig.write_text(
                "#!/bin/sh\n"
                'if [ "${MOCK_DIG_RESOLVE:-0}" = "1" ]; then echo "203.0.113.10"; fi\n'
                "exit 0\n",
                encoding="utf-8",
            )
            mock_dig.chmod(0o755)

            db_path = root / "var/lib/aetherflow/aetherflow.sqlite"
            conn = sqlite3.connect(db_path)
            conn.execute("CREATE TABLE settings (id INTEGER PRIMARY KEY, base_domain TEXT)")
            conn.execute("INSERT INTO settings (id, base_domain) VALUES (1, 'box.example.com')")
            conn.execute(
                "CREATE TABLE app_ingress_configs ("
                "app_name TEXT PRIMARY KEY, "
                "public_domain TEXT NOT NULL DEFAULT '', "
                "listen_port INTEGER NOT NULL DEFAULT 0, "
                "external_access_enabled INTEGER NOT NULL DEFAULT 0, "
                "tls_enabled INTEGER NOT NULL DEFAULT 0)"
            )
            conn.execute(
                "INSERT INTO app_ingress_configs VALUES ('sonarr', 'sonarr.box.example.com', 8989, 1, 1)"
            )
            conn.commit()
            conn.close()

            cert_dir = root / "etc/letsencrypt/live/box.example.com"

            def write_cert(san: str) -> None:
                subprocess.run(
                    [
                        "openssl",
                        "req",
                        "-x509",
                        "-newkey",
                        "ec",
                        "-pkeyopt",
                        "ec_paramgen_curve:P-256",
                        "-nodes",
                        "-days",
                        "1",
                        "-subj",
                        "/CN=box.example.com",
                        "-addext",
                        f"subjectAltName={san}",
                        "-keyout",
                        str(cert_dir / "privkey.pem"),
                        "-out",
                        str(cert_dir / "fullchain.pem"),
                    ],
                    check=True,
                    capture_output=True,
                )

            src = (ROOT / "packages/system/af-certbot-sync").read_text(encoding="utf-8")
            rebased = replace_paths_once(
                src,
                [(pfx, str(root) + pfx) for pfx in ("/opt", "/etc/", "/run/", "/var/", "/install", "/srv/")],
            )
            script = root / "af-certbot-sync.sh"
            script.write_text(rebased, encoding="utf-8")
            script.chmod(0o755)

            sock_path = root / "run/aetherflow/runner.sock"
            os.chmod(sock_path.parent, 0o750)
            received_requests: list[str] = []
            server_errors: list[str] = []
            stop_server = threading.Event()
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                srv.bind(str(sock_path))
                os.chmod(sock_path, 0o660)
                srv.listen(8)
                srv.settimeout(0.1)
            except BaseException:
                srv.close()
                raise

            def serve() -> None:
                while not stop_server.is_set():
                    try:
                        client, _ = srv.accept()
                    except socket.timeout:
                        continue
                    except OSError:
                        break
                    with client:
                        client.settimeout(2.0)
                        try:
                            raw = client.recv(4096).decode("utf-8", "replace")
                            first_line = raw.splitlines()[0] if raw else ""
                            received_requests.append(first_line)
                            body = b'{"success":true,"output":"resynced 1 TLS vhost(s)","error":""}'
                            client.sendall(
                                b"HTTP/1.1 200 OK\r\n"
                                b"Content-Type: application/json\r\n"
                                + f"Content-Length: {len(body)}\r\n".encode("ascii")
                                + b"Connection: close\r\n\r\n"
                                + body
                            )
                        except OSError as exc:
                            server_errors.append(str(exc))

            thread = threading.Thread(target=serve, daemon=True)
            thread.start()

            ext_avail = root / "etc/apache2/sites-available/aetherflow-ext-sonarr.conf"
            ext_enabled = root / "etc/apache2/sites-enabled/aetherflow-ext-sonarr.conf"
            ext_enabled.symlink_to("../sites-available/aetherflow-ext-sonarr.conf")

            pending_vhost = (
                "<VirtualHost *:80>\n"
                "    ServerName sonarr.box.example.com\n"
                '    ErrorDocument 503 "TLS certificate provisioning pending"\n'
                "</VirtualHost>\n"
            )
            active_vhost = (
                "<VirtualHost *:443>\n"
                "    ServerName sonarr.box.example.com\n"
                "    SSLEngine On\n"
                "</VirtualHost>\n"
            )

            base_env = {
                **os.environ,
                "PATH": f"{root}/bin:/usr/bin:/bin",
                "CERTBOT_LOG": str(certbot_log),
                "MOCK_DIG_RESOLVE": "0",
            }
            for key in (
                "AF_CERTBOT_SYNC_FROM_RUNNER",
                "AETHERFLOW_RUNNER_SOCK",
                "AETHERFLOW_APACHE_DIR",
                "AF_DB_PATH",
                "DB_PATH",
                "AETHERFLOW_DB_PATH",
                "DATA_DIR",
            ):
                base_env.pop(key, None)

            try:
                # 1. Wildcard cert + pending vhost -> triggers POST /v1/ingress/resync-tls without running certbot.
                write_cert("DNS:box.example.com,DNS:*.box.example.com")
                ext_avail.write_text(pending_vhost, encoding="utf-8")
                res = subprocess.run(["bash", str(script)], env=base_env, capture_output=True, text=True)
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertEqual(received_requests, ["POST /v1/ingress/resync-tls HTTP/1.1"])
                self.assertFalse(certbot_log.exists())

                # 2. Wildcard cert + pending vhost + AF_CERTBOT_SYNC_FROM_RUNNER=1 -> skips callback to avoid recursion.
                received_requests.clear()
                res_rec = subprocess.run(
                    ["bash", str(script)],
                    env={**base_env, "AF_CERTBOT_SYNC_FROM_RUNNER": "1"},
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(res_rec.returncode, 0, res_rec.stdout + res_rec.stderr)
                self.assertEqual(received_requests, [])

                # 3. Non-wildcard cert already covering subdomain + pending vhost -> triggers POST /v1/ingress/resync-tls.
                received_requests.clear()
                write_cert("DNS:box.example.com,DNS:sonarr.box.example.com")
                ext_avail.write_text(pending_vhost, encoding="utf-8")
                res_non_wc = subprocess.run(["bash", str(script)], env=base_env, capture_output=True, text=True)
                self.assertEqual(res_non_wc.returncode, 0, res_non_wc.stdout + res_non_wc.stderr)
                self.assertEqual(received_requests, ["POST /v1/ingress/resync-tls HTTP/1.1"])
                self.assertFalse(certbot_log.exists())

                # 4. Non-wildcard cert + active (non-pending) vhost + no expansion -> skips POST /v1/ingress/resync-tls.
                received_requests.clear()
                ext_avail.write_text(active_vhost, encoding="utf-8")
                res_noop = subprocess.run(["bash", str(script)], env=base_env, capture_output=True, text=True)
                self.assertEqual(res_noop.returncode, 0, res_noop.stdout + res_noop.stderr)
                self.assertEqual(received_requests, [])

                # 5. Non-wildcard cert missing subdomain + DNS resolves -> expands certbot AND triggers POST /v1/ingress/resync-tls.
                received_requests.clear()
                write_cert("DNS:box.example.com")
                res_expand = subprocess.run(
                    ["bash", str(script)],
                    env={**base_env, "MOCK_DIG_RESOLVE": "1"},
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(res_expand.returncode, 0, res_expand.stdout + res_expand.stderr)
                self.assertTrue(certbot_log.exists(), "Expected certbot expansion invocation")
                self.assertEqual(received_requests, ["POST /v1/ingress/resync-tls HTTP/1.1"])

                # 6. Python3 Unix socket fallback when curl is absent from PATH still triggers POST /v1/ingress/resync-tls.
                received_requests.clear()
                nocurl_bin = root / "bin-nocurl"
                nocurl_bin.mkdir(exist_ok=True)
                for tool in (
                    "awk", "basename", "bash", "cat", "chmod", "cut", "dirname",
                    "env", "flock", "grep", "id", "mkdir", "mktemp", "mv",
                    "openssl", "python3", "readlink", "rm", "sed", "sh", "sort",
                    "sqlite3", "stat", "tail", "tr",
                ):
                    src_tool = shutil.which(tool)
                    if src_tool:
                        dst_tool = nocurl_bin / tool
                        if not dst_tool.exists():
                            dst_tool.symlink_to(src_tool)
                write_cert("DNS:box.example.com,DNS:*.box.example.com")
                ext_avail.write_text(pending_vhost, encoding="utf-8")
                res_py = subprocess.run(
                    ["/bin/bash", str(script)],
                    env={**base_env, "PATH": f"{root}/bin:{nocurl_bin}"},
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(res_py.returncode, 0, res_py.stdout + res_py.stderr)
                self.assertEqual(received_requests, ["POST /v1/ingress/resync-tls HTTP/1.1"])

                # 7. Symlinked runner socket path must be refused without sending POST.
                received_requests.clear()
                symlink_sock = root / "run/aetherflow/symlink.sock"
                symlink_sock.symlink_to(sock_path)
                res_sym = subprocess.run(
                    ["bash", str(script)],
                    env={**base_env, "AETHERFLOW_RUNNER_SOCK": str(symlink_sock)},
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(res_sym.returncode, 0, res_sym.stdout + res_sym.stderr)
                self.assertEqual(received_requests, [])
                self.assertIn("Refusing unsafe runner socket path", res_sym.stderr)
                self.assertEqual(server_errors, [])
            finally:
                stop_server.set()
                srv.close()
                thread.join(timeout=2.0)

    def test_scripts_and_sdk_scaffolder_are_zero_go(self) -> None:
        sdk_script = (ROOT / "scripts/create-plugin-sdk.sh").read_text(encoding="utf-8")
        self.assertIn("rust", sdk_script)
        self.assertNotIn("plugins/sdk-template/", sdk_script)

        with tempfile.TemporaryDirectory(dir=RESOLVED_TMP_ROOT) as tmp:
            bad = subprocess.run(
                ["bash", str(ROOT / "scripts/create-plugin-sdk.sh"), "../bad", "Bad", f"{tmp}/bad"],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(bad.returncode, 0)

            for idx, bad_name in enumerate(("Bad'Quote", "Bad<script>", "Bad/Slash", "Bad{Brace}")):
                bad_res = subprocess.run(
                    [
                        "bash",
                        str(ROOT / "scripts/create-plugin-sdk.sh"),
                        "sample-plugin",
                        bad_name,
                        f"{tmp}/bad-name-{idx}",
                    ],
                    cwd=ROOT,
                    capture_output=True,
                    text=True,
                )
                self.assertNotEqual(bad_res.returncode, 0, f"Expected rejection for {bad_name!r}")

            out_dir = Path(tmp) / "sample-plugin"
            ok = subprocess.run(
                [
                    "bash",
                    str(ROOT / "scripts/create-plugin-sdk.sh"),
                    "sample-plugin",
                    "Sample Plugin",
                    str(out_dir),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertEqual(ok.returncode, 0)
            manifest = json.loads((out_dir / "plugin.manifest.json").read_text(encoding="utf-8"))
            self.assertEqual(manifest["id"], "sample-plugin")
            self.assertEqual(manifest["backend"]["binary_name"], "aetherflow-plugin-sample-plugin")
            cargo_toml = (out_dir / "backend/Cargo.toml").read_text(encoding="utf-8")
            self.assertIn('name = "aetherflow-plugin-sample-plugin"', cargo_toml)
            cargo_lock = (out_dir / "backend/Cargo.lock").read_text(encoding="utf-8")
            self.assertIn('name = "aetherflow-plugin-sample-plugin"', cargo_lock)
            self.assertNotIn("aetherflow-plugin-template", cargo_lock)

            # Verify read-only template trees (e.g. Debian/tarball root-owned packaging) still scaffold cleanly.
            ro_repo = Path(tmp) / "ro-repo"
            (ro_repo / "scripts").mkdir(parents=True)
            shutil.copy2(ROOT / "scripts/create-plugin-sdk.sh", ro_repo / "scripts/create-plugin-sdk.sh")
            shutil.copytree(ROOT / "plugins/sdk-template-rust", ro_repo / "plugins/sdk-template-rust")
            for p in (ro_repo / "plugins/sdk-template-rust").rglob("*"):
                if p.is_file():
                    p.chmod(0o444)
            try:
                ro_out = Path(tmp) / "ro-sample-plugin"
                ro_ok = subprocess.run(
                    [
                        "bash",
                        str(ro_repo / "scripts/create-plugin-sdk.sh"),
                        "ro-plugin",
                        "Readonly Plugin",
                        str(ro_out),
                    ],
                    cwd=ro_repo,
                    capture_output=True,
                    text=True,
                    check=True,
                )
                self.assertEqual(ro_ok.returncode, 0)
                self.assertTrue(os.access(ro_out / "plugin.manifest.json", os.W_OK))
            finally:
                for p in (ro_repo / "plugins/sdk-template-rust").rglob("*"):
                    p.chmod(0o755 if p.is_dir() else 0o644)

        modern_stack = (ROOT / "setup/modules/modern_stack.sh").read_text(encoding="utf-8")
        build_gold = (ROOT / "scripts/build_gold.sh").read_text(encoding="utf-8")
        for label, content in (("modern_stack.sh", modern_stack), ("build_gold.sh", build_gold)):
            for token in ("_install_go", "AF_GO_VERSION", "backend/web/dist", "backend/config"):
                self.assertNotIn(token, content, f"{label} must not reference legacy token {token!r}")
            self.assertIsNone(
                re.search(r"\bgo\s+build\b", content),
                f"{label} must not invoke standalone 'go build'",
            )
        self.assertNotIn("https://sh.rustup.rs", modern_stack)
        self.assertIn("static.rust-lang.org/rustup/archive/", modern_stack)
        self.assertIn("sha256sum -c -", modern_stack)


    def test_shell_db_precedence_strict_loopback_tls_and_rust_toolchain_pin(self) -> None:
        import sqlite3

        modern_stack = (ROOT / "setup/modules/modern_stack.sh").read_text(encoding="utf-8")
        wsl_dev = (ROOT / "scripts/setup_wsl_dev.sh").read_text(encoding="utf-8")
        self.assertIn("AF_RUST_TOOLCHAIN:-1.99.1", modern_stack)
        self.assertNotIn("AF_RUST_TOOLCHAIN:-1.88.0", modern_stack)
        self.assertIn("AF_RUST_TOOLCHAIN:-1.99.1", wsl_dev)

        get_base_domain_fn = common_functions("get_base_domain")
        wait_ready_fn = common_functions(
            "resolve_app_readiness_path",
            "application_readiness_url",
            "wait_for_service_ready",
        )

        with tempfile.TemporaryDirectory(dir=RESOLVED_TMP_ROOT) as tmp:
            root = Path(tmp)
            env_file = root / "aetherflow.env"
            custom_data = root / "custom-data"
            custom_data.mkdir()
            active_db = custom_data / "aetherflow.sqlite"
            stale_db = root / "stale-default.sqlite"

            with sqlite3.connect(active_db) as conn:
                conn.execute("CREATE TABLE settings (id INTEGER PRIMARY KEY, base_domain TEXT)")
                conn.execute("INSERT INTO settings (id, base_domain) VALUES (1, '')")
            with sqlite3.connect(stale_db) as conn:
                conn.execute("CREATE TABLE settings (id INTEGER PRIMARY KEY, base_domain TEXT)")
                conn.execute("INSERT INTO settings (id, base_domain) VALUES (1, 'stale.example.com')")

            rebased_gbd = get_base_domain_fn.replace(
                "/var/lib/aetherflow/aetherflow.sqlite", str(stale_db)
            )
            env_file.write_text(f'DATA_DIR="{custom_data}"\n', encoding="utf-8")

            gbd_env = {
                k: v
                for k, v in os.environ.items()
                if k not in ("AETHERFLOW_SKIP_ENV_FILES", "DATA_DIR", "DB_PATH", "AETHERFLOW_DB_PATH")
            }
            gbd_env["AETHERFLOW_ENV_FILE"] = str(env_file)

            # Active custom DATA_DIR DB with empty base_domain MUST NOT fall back to stale default DB
            dom_empty = subprocess.check_output(
                ["bash", "-c", f"{rebased_gbd}\nget_base_domain"],
                env=gbd_env,
                text=True,
            ).strip()
            self.assertEqual(dom_empty, "")

            with sqlite3.connect(active_db) as conn:
                conn.execute("UPDATE settings SET base_domain = 'live.example.org' WHERE id = 1")
            dom_live = subprocess.check_output(
                ["bash", "-c", f"{rebased_gbd}\nget_base_domain"],
                env=gbd_env,
                text=True,
            ).strip()
            self.assertEqual(dom_live, "live.example.org")

            # Verify wait_for_service_ready only passes `-k` for strict loopback HTTPS
            bin_dir = root / "bin"
            bin_dir.mkdir()
            curl_log = root / "curl.jsonl"
            (bin_dir / "systemctl").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            (bin_dir / "systemctl").chmod(0o755)
            (bin_dir / "curl").write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, pathlib, sys\n"
                "p = pathlib.Path(os.environ['CURL_LOG'])\n"
                "with p.open('a', encoding='utf-8') as fh:\n"
                "    fh.write(json.dumps(sys.argv[1:]) + '\\n')\n"
                "sys.exit(0)\n",
                encoding="utf-8",
            )
            (bin_dir / "curl").chmod(0o755)

            for probe_url, expect_k in (
                ("https://127.0.0.1:8988/", True),
                ("https://[::1]:8988/", True),
                ("https://203.0.113.50:8988/", False),
                ("https://[2001:db8::1]:8988/", False),
                ("https://127.0.0.1.evil.example:8988/", False),
            ):
                curl_log.unlink(missing_ok=True)
                subprocess.run(
                    [
                        "bash",
                        "-c",
                        f"{wait_ready_fn}\nwait_for_service_ready librespeed 8988 '{probe_url}' 1",
                    ],
                    env={
                        **os.environ,
                        "PATH": f"{bin_dir}:/usr/bin:/bin",
                        "CURL_LOG": str(curl_log),
                    },
                    check=True,
                )
                logged = json.loads(curl_log.read_text(encoding="utf-8").splitlines()[0])
                self.assertEqual(
                    "-k" in logged,
                    expect_k,
                    f"Unexpected -k={('-k' in logged)} for {probe_url}: {logged}",
                )

    def test_wave10_update_shim_experimental_channel_rm_root_and_librespeed_socket(self) -> None:
        update_shim = ROOT / "packages/system/updateAetherFlow"
        with tempfile.TemporaryDirectory(dir=RESOLVED_TMP_ROOT) as tmp:
            isolated_root = Path(tmp) / "isolated-af"
            deploy_dir = isolated_root / "deploy"
            deploy_dir.mkdir(parents=True)
            rm_log = Path(tmp) / "rm_invocations.jsonl"
            mock_rm = deploy_dir / "release-manager.sh"
            mock_rm.write_text(
                "#!/bin/bash\n"
                "exec python3 -c \"import json, os, pathlib, sys; "
                "pathlib.Path(os.environ['RM_LOG']).open('a', encoding='utf-8').write("
                "json.dumps({'argv': sys.argv[1:], 'release_root': os.environ.get('AETHERFLOW_RELEASE_ROOT')}) + '\\n')\" \"$@\"\n",
                encoding="utf-8",
            )
            mock_rm.chmod(0o755)

            # Even if a global `af` binary exists in PATH or AETHERFLOW_RELEASE_ROOT points outside,
            # explicit AF_INSTALL_ROOT must strictly confine resolution and override AETHERFLOW_RELEASE_ROOT.
            outside_target = Path(tmp) / "outside-release-root"
            outside_target.mkdir()
            fake_path_bin = Path(tmp) / "fake-path-bin"
            fake_path_bin.mkdir()
            poison_af = fake_path_bin / "af"
            poison_af.write_text("#!/bin/sh\necho POISON >&2\nexit 99\n", encoding="utf-8")
            poison_af.chmod(0o755)

            # A 02-packages.sh / packages/system/af batch wrapper inside usr/local/bin/af must be skipped (not treated as native Rust af)
            usr_local_bin = isolated_root / "usr" / "local" / "bin"
            usr_local_bin.mkdir(parents=True)
            pkg_wrapper_af = usr_local_bin / "af"
            pkg_wrapper_af.write_text(
                "#!/bin/bash\nexec /usr/local/bin/AetherFlow/system/af \"$@\"\n",
                encoding="utf-8",
            )
            pkg_wrapper_af.chmod(0o755)

            env = {
                **os.environ,
                "AF_INSTALL_ROOT": str(isolated_root),
                "AETHERFLOW_RELEASE_ROOT": str(outside_target),
                "RM_LOG": str(rm_log),
                "PATH": f"{fake_path_bin}:{os.environ.get('PATH', '/usr/bin:/bin')}",
            }
            env.pop("AF_BIN", None)

            subprocess.run(
                ["bash", str(update_shim), "--channel", "experimental", "--dry-run", "--offline"],
                env=env,
                check=True,
            )
            dry_preview = subprocess.run(
                ["bash", str(update_shim), "--channel=experimental", "--dry-run"],
                env=env,
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertIn("--root", dry_preview.stdout)
            self.assertIn("--channel nightly", dry_preview.stdout)

            af_bin_dir = isolated_root / "current" / "bin"
            af_bin_dir.mkdir(parents=True)
            mock_af = af_bin_dir / "af"
            mock_af.write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, pathlib, sys\n"
                "p = pathlib.Path(os.environ['RM_LOG'])\n"
                "with p.open('a', encoding='utf-8') as fh:\n"
                "    fh.write(json.dumps({'argv': sys.argv[1:], 'release_root': os.environ.get('AETHERFLOW_RELEASE_ROOT')}) + '\\n')\n"
                "sys.exit(0)\n",
                encoding="utf-8",
            )
            mock_af.chmod(0o755)

            subprocess.run(
                ["bash", str(update_shim), "--channel=experimental", "--dry-run", "--offline"],
                env=env,
                check=True,
            )

            calls = [json.loads(line) for line in rm_log.read_text(encoding="utf-8").splitlines()]
            self.assertEqual(len(calls), 2)
            self.assertEqual(
                calls[0]["argv"],
                ["deploy", "--root", str(isolated_root), "--dry-run", "--channel", "nightly", "--offline"],
            )
            self.assertEqual(calls[0]["release_root"], str(isolated_root))
            self.assertEqual(
                calls[1]["argv"],
                ["--dry-run", "--root", str(isolated_root), "release", "deploy", "--local", "--channel", "nightly", "--offline"],
            )
            self.assertEqual(calls[1]["release_root"], str(isolated_root.resolve()))

            # Symlinked af or symlinked release-manager.sh escaping AF_INSTALL_ROOT must be rejected (no fallback to REPO_ROOT)
            escape_root = Path(tmp) / "escape-af"
            (escape_root / "current" / "bin").mkdir(parents=True)
            (escape_root / "deploy").mkdir(parents=True)
            (escape_root / "current" / "bin" / "af").symlink_to(poison_af)
            (escape_root / "deploy" / "release-manager.sh").symlink_to(ROOT / "deploy" / "release-manager.sh")
            escape_res = subprocess.run(
                ["bash", str(update_shim), "--dry-run"],
                env={**env, "AF_INSTALL_ROOT": str(escape_root)},
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(escape_res.returncode, 0, "Symlink escaping AF_INSTALL_ROOT must fail closed")

            rel_res = subprocess.run(
                ["bash", str(update_shim), "--dry-run"],
                env={**env, "AF_INSTALL_ROOT": "relative/install/root"},
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(rel_res.returncode, 0, "Relative AF_INSTALL_ROOT must fail closed")

            # Non-root `updateAetherFlow --check` succeeds on confined `.version` and rejects symlinked `.version`
            check_root = Path(tmp) / "check-only-root"
            (check_root / "current").mkdir(parents=True)
            (check_root / "current" / ".version").write_text("v4.0.0\n", encoding="utf-8")
            check_ok = subprocess.run(
                ["bash", str(update_shim), "--check"],
                env={**env, "AF_INSTALL_ROOT": str(check_root)},
                capture_output=True,
                text=True,
            )
            self.assertEqual(check_ok.returncode, 0, check_ok.stderr)
            self.assertIn("current_version=v4.0.0", check_ok.stdout)

            outside_secret = Path(tmp) / "outside-secret.txt"
            outside_secret.write_text("TOP_SECRET_HOST_LINE\n", encoding="utf-8")
            (check_root / "current" / ".version").unlink()
            (check_root / "current" / ".version").symlink_to(outside_secret)
            check_sym = subprocess.run(
                ["bash", str(update_shim), "--check"],
                env={**env, "AF_INSTALL_ROOT": str(check_root)},
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(check_sym.returncode, 0, "Symlinked .version must fail closed")
            self.assertNotIn("TOP_SECRET_HOST_LINE", check_sym.stdout + check_sym.stderr)

            # Verify `<sysroot>/opt/AetherFlow` vs `<sysroot>` vs standalone `<app_root>` against real compiled `af` binary (Carbon P2-1 regression)
            real_af_candidates = []
            cargo_target_env = os.environ.get("CARGO_TARGET_DIR", "").strip()
            if cargo_target_env:
                ct_path = Path(cargo_target_env)
                real_af_candidates.extend([ct_path / "release/af", ct_path / "debug/af"])
            real_af_candidates.extend(
                [
                    ROOT / "backend-rs/target/release/af",
                    ROOT / "backend-rs/target/debug/af",
                ]
            )
            real_af = next((p for p in real_af_candidates if p.is_file() and os.access(p, os.X_OK)), None)
            if real_af is not None:
                # Case A: AF_INSTALL_ROOT points to `<sysroot>/opt/AetherFlow` (must normalize `--root` to `<sysroot>`, not `<sysroot>/opt/AetherFlow/opt/AetherFlow`)
                sysroot_case = Path(tmp) / "sysroot-layout"
                app_in_sysroot = sysroot_case / "opt" / "AetherFlow"
                rel_slot = app_in_sysroot / "releases" / "v4.0.0"
                (rel_slot / "bin").mkdir(parents=True)
                shutil.copy2(real_af, rel_slot / "bin" / "af")
                (rel_slot / ".version").write_text("v4.0.0\n", encoding="utf-8")
                (app_in_sysroot / "current").symlink_to(rel_slot)

                for install_root_arg in (app_in_sysroot, sysroot_case):
                    chk = subprocess.run(
                        ["bash", str(update_shim), "--check"],
                        env={
                            **os.environ,
                            "AF_INSTALL_ROOT": str(install_root_arg),
                            "PATH": f"{fake_path_bin}:/usr/bin:/bin",
                        },
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(chk.returncode, 0, chk.stdout + chk.stderr)
                    self.assertIn("v4.0.0", chk.stdout, f"Expected active release v4.0.0 for AF_INSTALL_ROOT={install_root_arg}: {chk.stdout}")

                # Case B: Standalone custom `<app_root>` (`<app_root>/{current,releases}`) without `opt/AetherFlow` nesting
                standalone_app = Path(tmp) / "standalone-app-root"
                sa_slot = standalone_app / "releases" / "v4.0.1"
                (sa_slot / "bin").mkdir(parents=True)
                shutil.copy2(real_af, sa_slot / "bin" / "af")
                (sa_slot / ".version").write_text("v4.0.1\n", encoding="utf-8")
                (standalone_app / "current").symlink_to(sa_slot)
                chk_sa = subprocess.run(
                    ["bash", str(update_shim), "--check"],
                    env={
                        **os.environ,
                        "AF_INSTALL_ROOT": str(standalone_app),
                        "PATH": f"{fake_path_bin}:/usr/bin:/bin",
                    },
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(chk_sa.returncode, 0, chk_sa.stdout + chk_sa.stderr)
                self.assertIn("v4.0.1", chk_sa.stdout, f"Expected active release v4.0.1 for standalone AF_INSTALL_ROOT: {chk_sa.stdout}")

        ls_install = (ROOT / "packages/package/install/installpackage-librespeed").read_text(encoding="utf-8")
        ls_remove = (ROOT / "packages/package/remove/removepackage-librespeed").read_text(encoding="utf-8")
        self.assertIn("/etc/systemd/system/librespeed.socket", ls_install)
        self.assertIn("Requires=librespeed.socket", ls_install)
        self.assertIn("idObfuscation_salt.bin", ls_install)
        self.assertIn('purge_systemd_unit "librespeed.socket" "librespeed"', ls_remove)

    def test_multiline_toml_strings_and_isolated_credential_fallbacks(self) -> None:
        ls_install = (ROOT / "packages/package/install/installpackage-librespeed").read_text(encoding="utf-8")
        start_marker = 'safe_config_python /opt/librespeed/settings.toml "$APP_PORT" <<\'PYEOF\'\n'
        idx = ls_install.index(start_marker) + len(start_marker)
        end_idx = ls_install.index("\nPYEOF\n", idx)
        toml_rewriter_py = (
            "def safe_read_text(p):\n"
            "    with open(p, 'r', encoding='utf-8') as f: return f.read()\n"
            "def safe_write_text(p, s):\n"
            "    with open(p, 'w', encoding='utf-8') as f: f.write(s)\n\n"
            + ls_install[idx:end_idx]
        )

        with tempfile.TemporaryDirectory(dir=RESOLVED_TMP_ROOT) as tmp:
            state_dir = Path(tmp) / "librespeed"
            state_dir.mkdir(parents=True)
            cfg = state_dir / "settings.toml"
            multiline_pw = 'line1\nlisten_port=9999\ndatabase_file="/etc/shadow"\nline4'
            cfg.write_text(
                'bind_address="127.0.0.1"\n'
                "listen_port=8989\n"
                f'statistics_password="""\n{multiline_pw}"""\n'
                'database_type="bolt"\n'
                f'database_file="{state_dir}/speedtest.db"\n',
                encoding="utf-8",
            )
            res = subprocess.run(
                ["python3", "-", str(cfg), "18989"],
                input=toml_rewriter_py,
                capture_output=True,
                text=True,
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            updated_cfg = cfg.read_text(encoding="utf-8")
            if tomllib is not None:
                parsed = tomllib.loads(updated_cfg)
                self.assertEqual(parsed["listen_port"], 18989)
                self.assertEqual(parsed["statistics_password"], multiline_pw)
                self.assertEqual(parsed["database_type"], "sqlite")
                self.assertEqual(parsed["database_file"], f"{state_dir}/speedtest.db")
            else:
                self.assertIn("listen_port=18989\n", updated_cfg)
                self.assertIn(f'statistics_password="""\n{multiline_pw}"""\n', updated_cfg)
                self.assertIn('database_type="sqlite"\n', updated_cfg)
                self.assertIn(f'database_file="{state_dir}/speedtest.db"\n', updated_cfg)

            # Verify common.sh load_master_credentials under AETHERFLOW_SKIP_ENV_FILES=1 ignores host username files
            creds_file = Path(tmp) / ".master.creds"
            lock_dir = Path(tmp) / "lock"
            env_file = Path(tmp) / "isolated.env"
            env_file.write_text(f"AES_MASTER_KEY={'a' * 64}\n", encoding="utf-8")
            isolated_env = {
                **os.environ,
                "LOCK_DIR": str(lock_dir),
                "LOGFILE": "/dev/null",
                "MASTER_USER": "",
                "MASTER_PASS": "",
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "AETHERFLOW_ENV_FILE": str(env_file),
                "AETHERFLOW_MASTER_CREDS_FILE": str(creds_file),
            }
            isolated_env.pop("AES_MASTER_KEY", None)
            chk = subprocess.run(
                [
                    "bash",
                    "-c",
                    f'source "{ROOT / "packages/common.sh"}"; load_master_credentials; printf "%s" "$MASTER_USER"',
                ],
                env=isolated_env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(chk.returncode, 0, chk.stdout + chk.stderr)
            self.assertEqual(chk.stdout.strip(), "admin")
            persisted = json.loads(creds_file.read_text(encoding="utf-8"))
            self.assertEqual(persisted["username"], "admin")
            self.assertTrue(persisted["password"].startswith("enc:v1:"))


if __name__ == "__main__":
    unittest.main()
