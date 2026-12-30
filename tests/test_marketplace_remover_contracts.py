import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import read_common_sh_source, replace_paths_once


def production_functions(*names):
    names = tuple(dict.fromkeys(('af_prepare_logfile_path', 'af_logged', 'af_logged_stderr', *names)))
    if 'safe_rm_rf' in names:
        names = tuple(dict.fromkeys((*names, 'validate_config_paths', 'safe_config_python')))
    source = read_common_sh_source()
    functions = []
    for name in names:
        start = source.index(f"\n{name}() ") + 1
        function_lines = []
        in_heredoc = False
        for line in source[start:].splitlines(keepends=True):
            function_lines.append(line)
            if in_heredoc:
                if line.rstrip("\n") == "PYEOF":
                    in_heredoc = False
            elif "<<'PYEOF'" in line:
                in_heredoc = True
            elif line in ("}\n", ")\n"):
                break
        functions.append("".join(function_lines))
    return "\n".join(functions)


FAKE_COMMAND = r'''#!/usr/bin/python3
import os
from pathlib import Path
import sys

program = Path(sys.argv[0]).name
arguments = sys.argv[1:]
operation = arguments[0] if program == "systemctl" and arguments else program
if program == "systemctl":
    if operation == "show":
        print(os.environ.get("UNIT_STATE", "LoadState=loaded\nActiveState=inactive\nMainPID=0\nUnitFileState=disabled"))
        sys.exit(int(os.environ.get("SHOW_STATUS", "0")))
    sys.exit(int(os.environ.get("SYSTEMCTL_" + operation.upper().replace("-", "_") + "_STATUS", "0")))
if program == "curl":
    sys.exit(int(os.environ.get("CURL_STATUS", "0")))
'''


FAKE_PYTHON_HTTP = r'''#!/usr/bin/python3
import io
import json
import os
from pathlib import Path
import sys
from unittest.mock import patch
import urllib.error

if os.environ.get("MOCK_HTTP") != "1":
    os.execv("/usr/bin/python3", ["/usr/bin/python3", *sys.argv[1:]])
root = Path(os.environ["TEST_ROOT"])
config = json.loads((root / "http-config.json").read_text())
completed = bool(config.get("StartupWizardCompleted", False))

def open_request(request, timeout=None):
    global completed
    method = request.get_method()
    path = request.full_url.split("127.0.0.1:", 1)[1].split("/", 1)[1]
    record = {"method": method, "path": "/" + path, "body": json.loads(request.data) if request.data else None}
    with (root / "http-requests.jsonl").open("a") as output:
        output.write(json.dumps(record) + "\n")
    if os.environ.get("HTTP_UNREACHABLE") == "1" or record["path"] == os.environ.get("HTTP_FAIL_PATH"):
        raise urllib.error.URLError("synthetic endpoint failure")
    transient_path = os.environ.get("HTTP_TRANSIENT_FAIL_PATH", "")
    transient_count = int(os.environ.get("HTTP_TRANSIENT_FAIL_COUNT", "0") or "0")
    if transient_path and record["path"] == transient_path and transient_count > 0:
        counter_file = root / "http-transient-count.txt"
        seen = int(counter_file.read_text()) if counter_file.exists() else 0
        if seen < transient_count:
            counter_file.write_text(str(seen + 1))
            raise urllib.error.URLError(ConnectionRefusedError(111, "Connection refused"))
    if path.startswith("api/"):
        return io.BytesIO(json.dumps(config).encode())
    if path == "System/Info/Public":
        payload = {"StartupWizardCompleted": completed}
    elif path == "Startup/Complete":
        completed = os.environ.get("HTTP_INCOMPLETE") != "1"
        payload = {}
    else:
        payload = {}
    return io.BytesIO(json.dumps(payload).encode())

args = sys.argv[1:]
while args and args[0].startswith("-") and args[0] != "-":
    args = args[1:]
sys.argv = args
with patch("urllib.request.urlopen", side_effect=open_request), patch("time.sleep"):
    exec(compile(sys.stdin.read(), "<production-bootstrap>", "exec"), {"__name__": "__main__"})
'''


class MarketplaceRemoverContractsTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.bin = self.root / "fake-bin"
        self.bin.mkdir()
        for command in ("systemctl", "curl"):
            self.file("fake-bin/" + command, FAKE_COMMAND).chmod(0o755)
        self.file("fake-bin/python3", FAKE_PYTHON_HTTP).chmod(0o755)

    def file(self, relative, content="synthetic-user-data"):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        return path

    def rebase(self, source):
        return replace_paths_once(source, [(prefix, str(self.root) + prefix) for prefix in
                                          ("/etc/", "/var/", "/opt/", "/home/", "/install/", "/usr/local/", "/usr/bin/", "/usr/sbin/", "/usr/share/", "/usr/lib/", "/usr/libexec/", "/run/", "/srv/", "/mnt/")])

    def run_shell(self, source, helpers=(), **environment):
        preamble = '''set -euo pipefail
require_root() { :; }
log_info() { printf '%s\\n' "$*"; }
log_warn() { printf '%s\\n' "$*" >&2; }
print_info() { printf '%s\\n' "$*"; }
print_error() { printf '%s\\n' "$*" >&2; }
report_progress() { printf '[PROGRESS:%s] %s\\n' "$1" "$2"; }
remove_lock() { rm -f "$TEST_ROOT/install/.$1.lock"; }
write_lock() { mkdir -p "$TEST_ROOT/install"; touch "$TEST_ROOT/install/.$1.lock"; }
'''
        common = preamble + self.rebase(production_functions(*helpers)) if helpers else preamble
        self.file("packages/common.sh", common)
        return subprocess.run(["bash", "-c", common + "\n" + source], env={
            **os.environ, "PATH": f"{self.bin}:{os.environ['PATH']}", "TEST_ROOT": str(self.root),
            "LOGFILE": str(self.root / "test.log"), "MASTER_USER": "master-test-user", "MASTER_PASS": "master-test-password",
            **environment,
        }, capture_output=True, text=True, timeout=20)

    def test_live_or_unknown_processes_and_enabled_units_still_block_teardown(self):
        for active, main_pid, file_state in (("failed", "1234", "disabled"), ("failed", "", "disabled"), ("active", "0", "disabled"), ("inactive", "0", "enabled")):
            with self.subTest(active=active, main_pid=main_pid, file_state=file_state):
                result = self.run_shell('systemd_unit_inactive unsafe.service true', helpers=("systemd_unit_inactive",),
                                        UNIT_STATE=f"LoadState=loaded\nActiveState={active}\nMainPID={main_pid}\nUnitFileState={file_state}")
                self.assertNotEqual(result.returncode, 0)

    def test_removal_goes_on_without_apache_only_when_it_is_really_stopped(self):
        for command in ("apache2ctl", "a2dissite"):
            self.file("fake-bin/" + command, FAKE_COMMAND).chmod(0o755)
        repo_root = Path(__file__).resolve().parents[1]
        script = "packages/package/remove/removepackage-organizr"
        self.file(script, self.rebase((repo_root / script).read_text(encoding="utf-8")))
        for state, show_status, removed in (("inactive", "0", True), ("failed", "0", True), ("active", "0", False),
                                            ("activating", "0", False), ("reloading", "0", False), ("", "1", False)):
            with self.subTest(state=state):
                data = self.file("var/www/organizr/data/org.db")
                result = self.run_shell(
                    f'bash "$TEST_ROOT/{script}"',
                    helpers=("validate_config_paths", "safe_config_python", "safe_rm_rf", "purge_app_archive_backups",
                             "remove_apache_app_listener", "detach_apache_app_site"),
                    DELETE_DATA="true", UNIT_STATE=state, SHOW_STATUS=show_status, SYSTEMCTL_RELOAD_STATUS="1")
                self.assertEqual((result.returncode == 0, data.exists()), (removed, not removed), result.stdout + result.stderr)

    def test_rutorrent_keeps_the_file_that_apache_includes_until_it_is_removed(self):
        self.file("fake-bin/a2dissite", FAKE_COMMAND).chmod(0o755)
        self.file("fake-bin/apache2ctl", '#!/bin/bash\ncat "$TEST_ROOT/etc/aetherflow/rutorrent-proxy-token.conf" && [[ ! -e "$TEST_ROOT/broken" ]]\n').chmod(0o755)
        script = "packages/package/remove/removepackage-rutorrent"
        self.file(script, self.rebase((Path(__file__).resolve().parents[1] / script).read_text(encoding="utf-8")))
        token = self.root / "etc/aetherflow/rutorrent-proxy-token.conf"
        for name, before, broken, during in (("installed", "Require expr token", False, "Require expr token"),
                                             ("an earlier removal deleted the file", None, False, "Require all denied"),
                                             ("Apache's configuration is broken", "Require expr token", True, "Require expr token")):
            with self.subTest(name):
                if before:
                    self.file("etc/aetherflow/rutorrent-proxy-token.conf", before)
                data = self.file("var/www/rutorrent/share/mine.txt")
                if broken:
                    self.file("broken")
                (self.root / "var/log/aetherflow/remove-rutorrent.log").unlink(missing_ok=True)
                result = self.run_shell(
                    f'bash "$TEST_ROOT/{script}"',
                    helpers=("validate_config_paths", "safe_config_python", "write_config_file", "safe_rm_rf",
                             "purge_app_archive_backups", "remove_apache_app_listener", "detach_apache_app_site"),
                    DELETE_DATA="true", UNIT_STATE="active")
                log = (self.root / "var/log/aetherflow/remove-rutorrent.log").read_text()
                self.assertIn(during, log)
                self.assertEqual((result.returncode != 0, data.exists(), token.exists()), (broken,) * 3, result.stdout + result.stderr)

    def seed_servarr(self, config, api_version="v3", **environment):
        self.file("var/lib/sonarr/config.xml", "<Config><ApiKey>synthetic-api-key</ApiKey></Config>")
        self.file("http-config.json", json.dumps(config))
        (self.root / "http-requests.jsonl").unlink(missing_ok=True)
        result = self.run_shell(f'seed_servarr_credentials sonarr 8989 {api_version}',
                                helpers=("seed_servarr_master_user", "seed_servarr_credentials"), MOCK_HTTP="1", **environment)
        requests = [json.loads(line) for line in (self.root / "http-requests.jsonl").read_text().splitlines()]
        return result, requests

    def test_servarr_rotation_requires_both_explicit_credentials_and_permission(self):
        config = {"id": 1, "authenticationMethod": "forms", "username": "operator", "password": "operator-secret"}
        for environment, methods in (
            ({"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": ""}, ["GET"]),
            ({"AF_KEEP_EXISTING_SECRETS": "1", "AF_CONFIG_PASS": "requested-password"}, ["GET"]),
            ({"AF_KEEP_EXISTING_SECRETS": "0", "AF_CONFIG_PASS": "requested-password"}, ["GET", "PUT"]),
        ):
            with self.subTest(environment=environment):
                result, requests = self.seed_servarr(config, **environment)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual([request["method"] for request in requests], methods)

    def test_service_readiness_requires_both_http_and_an_active_service(self):
        for active_status, http_status, expected in (("0", "0", 0), ("1", "0", 1), ("0", "22", 1)):
            with self.subTest(active_status=active_status, http_status=http_status):
                result = self.run_shell('wait_for_service_ready example.service 18080 /health 2', helpers=("wait_for_service_ready",),
                                        SYSTEMCTL_IS_ACTIVE_STATUS=active_status, CURL_STATUS=http_status)
                self.assertEqual(result.returncode, expected, result.stdout + result.stderr)

    def test_normal_remove_never_inherits_ambient_purge_or_lifecycle_action(self):
        repo_root = Path(__file__).resolve().parents[1]
        source = (repo_root / "packages/system/af").read_text(encoding="utf-8")
        start = source.index("function _remove() {")
        end = source.index("\nfunction _cli()", start)
        self.file("install/.threadfin.lock", "")
        sentinel = self.file("operator-data", "retained\n")
        self.file(
            "remove/removepackage-threadfin",
            'printf "%s|%s|%s\\n" "$AF_LIFECYCLE_ACTION" "$AF_PACKAGE_ACTION" "$DELETE_DATA" > "$TEST_ROOT/remove-contract"\n'
            'if [[ "$DELETE_DATA" == true ]]; then rm -f "$TEST_ROOT/operator-data"; fi\n',
        )
        program = (
            "set -euo pipefail\n"
            'package_root() { printf "%s/remove\\n" "$TEST_ROOT"; }\n'
            'package_script() { printf "%s/remove/removepackage-%s\\n" "$TEST_ROOT" "$2"; }\n'
            'whiptail() { printf "threadfin\\n" >&2; }\n'
            "_function() { :; }\n"
            + self.rebase(source[start:end])
            + "\n_remove\n"
        )
        for purge in ("true", "false"):
            with self.subTest(ambient_purge=purge):
                result = subprocess.run(
                    ["bash", "-euc", program],
                    text=True,
                    capture_output=True,
                    timeout=15,
                    env={
                        **os.environ,
                        "TEST_ROOT": str(self.root),
                        "DELETE_DATA": purge,
                        "AF_LIFECYCLE_ACTION": "purge",
                        "AF_PACKAGE_ACTION": "purge",
                    },
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual((self.root / "remove-contract").read_text(encoding="utf-8"), "remove|remove|false\n")
                self.assertEqual(sentinel.read_text(encoding="utf-8"), "retained\n")


if __name__ == "__main__":
    unittest.main()
