import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest

import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import installer_common_functions as common_functions


REPO = Path(__file__).resolve().parents[1]
APPS = {"piped": 8280, "invidious": 8281}
HEAD = "a" * 40

PACKAGE_MANAGER = r'''#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys

root = Path(os.environ["TEST_ROOT"])
command = Path(sys.argv[0]).name
arguments = sys.argv[1:]
with (root / "commands").open("a") as output:
    output.write(command + " " + " ".join(arguments) + "\n")
state = root / "apt-packages.json"
packages = json.loads(state.read_text()) if state.exists() else {}
if command == "dpkg":
    assert len(arguments) == 4 and arguments[0] == "--compare-versions" and arguments[2] == "ge"
    current = tuple(int(part) for part in arguments[1].split("."))
    previous = tuple(int(part) for part in arguments[3].split("."))
    sys.exit(0 if current >= previous else 1)
elif command == "dpkg-query":
    if arguments[:1] != ["-W"]:
        sys.exit("Unexpected dpkg-query arguments")
    package = arguments[-1]
    if package not in packages:
        sys.exit(1)
    print("installed " + packages[package])
elif command == "apt-get":
    if arguments[:1] == ["update"]:
        sys.exit(0)
    if not arguments or arguments[0] not in ("install", "remove"):
        sys.exit("Unexpected apt-get arguments")
    skip_next = False
    for argument in arguments[1:]:
        if skip_next:
            skip_next = False
            continue
        if argument in ("-o", "--option"):
            skip_next = True
            continue
        if argument.startswith("-"):
            continue
        package, separator, version = argument.partition("=")
        if arguments[0] == "remove":
            packages.pop(package, None)
        else:
            packages[package] = version if separator else "2.0.0"
    state.write_text(json.dumps(packages))
else:
    sys.exit("Unexpected package manager")
'''

COMMON = r'''
record() { printf '%s\n' "$*" >> "$TEST_ROOT/commands"; }
require_root() { :; }
log_info() { :; }
log_warn() { printf '%s\n' "$*" >&2; }
print_warn() { printf '%s\n' "$*" >&2; }
get_base_domain() { printf '%s' "${MOCK_DOMAIN-example.com}"; }
print_error() { printf '%s\n' "$*" >&2; }
print_info() { printf '%s\n' "$*"; }
report_progress() { :; }
ensure_node() { record "ensure_node $*"; }
write_lock() { touch "$TEST_ROOT/install/.$1.lock"; }
remove_lock() { rm -f "$TEST_ROOT/install/.$1.lock"; }
purge_system_user() { record "purge_system_user $*"; }
id() { return 0; }
chown() { :; }
stat() {
    if [[ "$1" == -c && "$2" == %u && ( "$3" == "$TEST_ROOT/mock-bin/cargo" || "$3" == "$TEST_ROOT/mock-bin/rustc" ) ]]; then
        printf '0\n'
    else
        command stat "$@"
    fi
}
sleep() { :; }
curl() { [[ "${MOCK_FAIL_HTTP:-0}" != 1 ]]; }
systemctl() {
    record "systemctl $*"
    if [[ "$1" == restart && "${MOCK_FAIL_START:-0}" == 1 ]]; then return 42; fi
    if [[ "$1" == stop && "${MOCK_FAIL_STOP:-0}" == 1 ]]; then return 42; fi
    if [[ "$1" == disable && "${MOCK_FAIL_REMOVE:-0}" == 1 ]]; then return 42; fi
    local action="$1" unit load_state=not-found active_state=inactive main_pid=0 unit_file_state=disabled
    shift
    if [[ "$action" == show && "$*" == '-p ExecMainPID --value '* ]]; then
        unit="${@: -1}"
        [[ ! -f "$TEST_ROOT/systemd-state/${unit%.service}.active" ]] || main_pid=123
        printf '%s\n' "$main_pid"
        return 0
    fi
    if [[ "$action" == show && "$*" == '-p NRestarts --value '* ]]; then
        unit="${@: -1}"
        local base="${unit%.service}"
        if [[ -n "${MOCK_CRASH_LOOP_UNIT:-}" && ( "$unit" == "$MOCK_CRASH_LOOP_UNIT" || "$base" == "${MOCK_CRASH_LOOP_UNIT%.service}" ) ]]; then
            local counter_file="$TEST_ROOT/systemd-state/${base}.restarts"
            local count=0
            if [[ -f "$counter_file" ]]; then
                count=$(( $(cat "$counter_file") + 1 ))
            fi
            printf '%s\n' "$count" > "$counter_file"
            printf '%s\n' "$count"
        else
            printf '0\n'
        fi
        return 0
    fi
    if [[ "$action" == show && "$*" == '-p ActiveState '* ]]; then
        unit="${@: -1}"
        local base="${unit%.service}"
        if [[ -n "${MOCK_FAILED_UNIT:-}" && ( "$unit" == "$MOCK_FAILED_UNIT" || "$base" == "${MOCK_FAILED_UNIT%.service}" ) ]]; then
            printf 'ActiveState=failed\n'
        elif [[ -f "$TEST_ROOT/systemd-state/${base}.active" ]]; then
            printf 'ActiveState=active\n'
        else
            printf 'ActiveState=inactive\n'
        fi
        return 0
    fi
    local units=()
    for unit in "$@"; do
        [[ "$unit" == -* ]] || units+=("${unit%.service}")
    done
    for unit in "${units[@]}"; do
        case "$action" in
            start|restart)
                touch "$TEST_ROOT/systemd-state/$unit.active"
                if [[ "$unit" == af-invidious ]]; then
                    touch "$TEST_ROOT/systemd-state/af-invidious-companion.active"
                elif [[ "$unit" == af-piped-proxy ]]; then
                    mkdir -p "$TEST_ROOT/proc/123"
                    local proxy="$TEST_ROOT/opt/piped/piped-proxy"
                    if [[ "${MOCK_STALE_PROXY:-0}" == 1 ]]; then
                        cp "$proxy" "$TEST_ROOT/stale-piped-proxy"
                        proxy="$TEST_ROOT/stale-piped-proxy"
                    fi
                    ln -sfn "$proxy" "$TEST_ROOT/proc/123/exe"
                fi
                ;;
            stop)
                rm -f "$TEST_ROOT/systemd-state/$unit.active"
                [[ "$unit" != af-piped-proxy ]] || rm -f "$TEST_ROOT/proc/123/exe"
                ;;
            enable) touch "$TEST_ROOT/systemd-state/$unit.enabled" ;;
            disable) rm -f "$TEST_ROOT/systemd-state/$unit.enabled" ;;
            is-active)
                if [[ -n "${MOCK_INACTIVE_UNIT:-}" && ( "$unit" == "$MOCK_INACTIVE_UNIT" || "$unit" == "${MOCK_INACTIVE_UNIT%.service}" ) ]]; then
                    return 3
                fi
                [[ -f "$TEST_ROOT/systemd-state/$unit.active" ]] || return 3
                ;;
            show)
                [[ ! -f "$TEST_ROOT/etc/systemd/system/$unit.service" ]] || load_state=loaded
                if [[ -f "$TEST_ROOT/systemd-state/$unit.active" ]]; then
                    active_state=active
                    main_pid=123
                fi
                [[ ! -f "$TEST_ROOT/systemd-state/$unit.enabled" ]] || unit_file_state=enabled
                printf '%s\n' "LoadState=$load_state" "ActiveState=$active_state" "MainPID=$main_pid" "UnitFileState=$unit_file_state"
                ;;
            daemon-reload|reset-failed) ;;
            *) return 1 ;;
        esac
    done
    return 0
}
install() {
    local args=()
    while [[ $# -gt 0 ]]; do
        case "$1" in -o|-g) shift 2 ;; *) args+=("$1"); shift ;; esac
    done
    command install "${args[@]}"
}
runuser() {
    if [[ "$1" == --preserve-environment ]]; then shift; fi
    shift 3
    record "runuser $*"
    local clean_environment=false
    while [[ "${1:-}" == env ]]; do
        clean_environment=true
        shift
        [[ "${1:-}" != -i ]] || shift
        while [[ "${1:-}" == *=* ]]; do shift; done
    done
    if [[ "$1" == git ]]; then
        if [[ "$2" == clone ]]; then
            local target="${@: -1}"
            mkdir -p "$target/.git"
            if [[ "$target" == */backend ]]; then
                mkdir -p "$target/src/main/java/me/kavin/piped/server"
                printf '%s\n' 'new InetSocketAddress(Constants.PORT)' > "$target/src/main/java/me/kavin/piped/server/ServerLauncher.java"
            elif [[ "$target" == */source ]]; then
                mkdir -p "$target/assets/css"
                printf '%s\n' 'body { color: #000; }' > "$target/assets/css/default.css"
            fi
        elif [[ " $* " == *' rev-parse '* ]]; then
            printf '%s\n' aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
        fi
        return 0
    fi
    if [[ "$1" == psql ]]; then
        local sql
        sql="$(cat)"
        if [[ "$sql" == *'SELECT (SELECT count(*) FROM pg_database'* ]]; then
            printf '%s\n' "${MOCK_PG_REMAINING-0}"
        fi
        return 0
    fi
    if [[ "$1" == pg_dump ]]; then printf 'fixture SQL backup\n'; return 0; fi
    if [[ "$1" == cp ]]; then command cp "${@:2}"; return; fi
    if [[ "$clean_environment" == true ]]; then
        if [[ "${MOCK_FAIL_BUILD:-0}" == 1 ]]; then return 42; fi
        if [[ "$1" == python3 && "$2" == -I && "$3" == - ]]; then command "$@"; return; fi
        if [[ "$1" == rustc && "${2:-}" == --version ]]; then printf 'rustc 1.90.0 (fixture)\n'; return 0; fi
        if [[ "$1" == npm ]]; then return 0; fi
        if [[ "$1" == cargo ]]; then
            local release="$INSTALL_DIR/proxy/target/release"
            mkdir -p "$release/deps"
            printf 'compiled Piped proxy\n' > "$release/deps/piped_proxy-fixture"
            ln "$release/deps/piped_proxy-fixture" "$release/piped-proxy"
        elif [[ "$*" == *gradlew* ]]; then
            mkdir -p "${@: -1}/build/libs"
            touch "${@: -1}/build/libs/piped-1.0-all.jar"
            if [[ "${MOCK_LINKED_JAR:-0}" == 1 ]]; then
                ln "${@: -1}/build/libs/piped-1.0-all.jar" "${@: -1}/linked.jar"
            fi
        elif [[ "$*" == *pnpm* ]]; then
            mkdir -p "$INSTALL_DIR/frontend/dist"
            printf 'Piped frontend' > "$INSTALL_DIR/frontend/dist/index.html"
        elif [[ "$1" == bash && ( "$3" == 'cd "$1"; make' || "$3" == 'cd "$1"; ./invidious --migrate' ) ]]; then
            :
        else
            print_error "Unexpected clean-environment command: $*"
            return 1
        fi
        return 0
    fi
    print_error "Unexpected runuser command: $*"
    return 1
}
'''

OVERRIDES = r'''
youtube_asset() {
    if [[ "${MOCK_BAD_ASSET:-0}" == 1 ]]; then return 42; fi
    local fixture=companion
    case "$1" in
        crystal-lang/crystal) fixture=crystal ;;
        McEveritts/obsidian-invidious) fixture=obsidian ;;
    esac
    cp "$TEST_ROOT/$fixture.tar.gz" "$4"
}
'''


RUNUSER_MOCK = r'''#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys

root = Path(os.environ.get("TEST_ROOT") or "__TEST_ROOT__")
env_file = root / ".af-test-env.json"
snapshot = json.loads(env_file.read_text()) if env_file.exists() else {}
args = sys.argv[1:]
if args and args[0] == "--preserve-environment":
    args = args[1:]
if "--" in args:
    inner = args[args.index("--") + 1:]
else:
    inner = args[3:]
with (root / "commands").open("a") as output:
    output.write("runuser " + " ".join(inner) + "\n")
while inner and inner[0] == "env":
    inner = inner[1:]
    if inner and inner[0] == "-i":
        inner = inner[1:]
    while inner and "=" in inner[0] and not inner[0].startswith("-"):
        inner = inner[1:]
if inner and inner[0] == "psql":
    sql = sys.stdin.read()
    if "SELECT (SELECT count(*) FROM pg_database" in sql:
        print(os.environ.get("MOCK_PG_REMAINING", snapshot.get("MOCK_PG_REMAINING", "0")))
    sys.exit(0)
if inner and inner[0] == "pg_dump":
    print("fixture SQL backup")
    sys.exit(0)
sys.exit(1)
'''


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class YouTubeLifecycleTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="af-youtube-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for directory in ("etc/systemd/system", "etc/aetherflow", "var/lib", "var/log/aetherflow", "opt", "install", "tmp", "mock-bin", "systemd-state"):
            (self.root / directory).mkdir(parents=True)
        for command in ("apt-get", "dpkg-query", "dpkg"):
            executable = self.root / "mock-bin" / command
            executable.write_text(PACKAGE_MANAGER)
            executable.chmod(0o755)
        for command in ("cargo", "rustc"):
            executable = self.root / "mock-bin" / command
            executable.write_text("#!/bin/sh\nexit 99\n")
            executable.chmod(0o755)
        runuser_exec = self.root / "mock-bin/runuser"
        runuser_exec.write_text(RUNUSER_MOCK.replace("__TEST_ROOT__", str(self.root)))
        runuser_exec.chmod(0o755)
        journalctl_exec = self.root / "mock-bin/journalctl"
        journalctl_exec.write_text(
            "#!/bin/sh\nprintf '(6)No such device or address: AH00091: fixture journal line\\n'\n"
        )
        journalctl_exec.chmod(0o755)
        self.command_path = os.pathsep.join((str(self.root / "mock-bin"), str(Path(sys.executable).parent), os.environ.get("PATH", "")))
        helpers = common_functions("af_set_stage", "af_write_failure_receipt", "safe_config_python", "validate_config_paths", "write_config_file", "set_config_value", "node_build", "write_app_version", "systemd_unit_inactive", "stop_systemd_unit", "quiesce_services_for_rollback", "purge_systemd_unit", "safe_rm_rf", "safe_restore_path_from_backup", "backup_postgresql_database", "restore_postgresql_database")
        (self.root / "common.sh").write_text(COMMON + self.rewrite(helpers))
        (self.root / "overrides.sh").write_text(OVERRIDES)
        helper = self.rewrite((REPO / "packages/youtube-common.sh").read_text())
        (self.root / "youtube-common.sh").write_text(helper)
        for fixture, filename in (("crystal", "crystal/bin/crystal"), ("companion", "invidious_companion")):
            source = self.root / filename
            source.parent.mkdir(parents=True, exist_ok=True)
            source.write_text("#!/bin/sh\nexit 0\n")
            with tarfile.open(self.root / f"{fixture}.tar.gz", "w:gz") as archive:
                archive.add(source, arcname=filename)
        import hashlib, io
        obsidian_css = b"/* obsidian stub */\nbody { background: #000; }\n"
        obsidian_sha = hashlib.sha256(obsidian_css).hexdigest()
        obsidian_files = {
            "obsidian-invidious-v0.1.0/dist/assets/css/obsidian-default.css": (obsidian_css, 0o644),
            "obsidian-invidious-v0.1.0/dist/SHA256SUMS": (f"{obsidian_sha}  assets/css/obsidian-default.css\n".encode(), 0o644),
            "obsidian-invidious-v0.1.0/deploy/aetherflow-apache-cache.conf": (b"Header set Cache-Control \"public, max-age=0, must-revalidate\"\n", 0o644),
            "obsidian-invidious-v0.1.0/scripts/apply-obsidian-invidious.sh": (
                b"#!/bin/bash\nset -euo pipefail\ncmd=\"$1\"; shift\ntarget=\"\" dist=\"\" manifest=\"\"\n"
                b"while [[ $# -gt 0 ]]; do\n"
                b"  case \"$1\" in --target) target=\"$2\"; shift 2 ;; --dist) dist=\"$2\"; shift 2 ;; --manifest) manifest=\"$2\"; shift 2 ;; --owner|--group|--check-url) shift 2 ;; *) shift ;; esac\n"
                b"done\n"
                b"if [[ \"$cmd\" == apply ]]; then\n"
                b"  grep -q 'BEGIN OBSIDIAN-INVIDIOUS' \"$target/assets/css/default.css\" || printf '\\n/* BEGIN OBSIDIAN-INVIDIOUS */\\n' >> \"$target/assets/css/default.css\"\n"
                b"  printf '{\"version\":\"0.1.0\"}\\n' > \"$manifest\"\n"
                b"elif [[ \"$cmd\" == verify ]]; then\n"
                b"  grep -q 'BEGIN OBSIDIAN-INVIDIOUS' \"$target/assets/css/default.css\" && test -f \"$manifest\"\n"
                b"fi\n",
                0o755,
            ),
        }
        with tarfile.open(self.root / "obsidian.tar.gz", "w:gz") as archive:
            for arcname, (payload, mode) in obsidian_files.items():
                info = tarfile.TarInfo(arcname)
                info.size = len(payload)
                info.mode = mode
                archive.addfile(info, io.BytesIO(payload))

    def rewrite(self, source):
        return re.sub(r"/(?:etc|opt|var/lib|var/log|tmp)/", lambda match: str(self.root) + match.group(), source)

    def run_script(self, app, action="install", **environment):
        source = (REPO / f"packages/package/{action}/{action}package-{app}").read_text()
        source = self.rewrite(source)
        source = source.replace('${SELF_DIR}/../../common.sh', str(self.root / "common.sh"))
        source = source.replace('${SELF_DIR}/../../youtube-common.sh', str(self.root / "youtube-common.sh"))
        source = source.replace("youtube_init " + app, 'source "$TEST_ROOT/overrides.sh"\nyoutube_init ' + app)
        path = self.root / "script.sh"
        path.write_text(source)
        run_env = dict(
            os.environ,
            TEST_ROOT=str(self.root),
            AF_PROC_ROOT=str(self.root / "proc"),
            PATH=self.command_path,
            **environment,
        )
        (self.root / ".af-test-env.json").write_text(
            json.dumps({k: v for k, v in run_env.items() if k.startswith(("TEST_", "MOCK_"))})
        )
        return subprocess.run(["bash", str(path)], text=True, capture_output=True, env=run_env)


    def test_purge_preserves_files_until_postgresql_teardown_is_verified(self):
        app = "piped"
        result = self.run_script(app)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        config = self.root / "etc" / app / "config.properties"
        marker = self.root / "install" / f".{app}.lock"
        for remaining in ("", "1"):
            with self.subTest(remaining=remaining):
                result = self.run_script(app, "remove", DELETE_DATA="true", MOCK_PG_REMAINING=remaining)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("PostgreSQL database or role verification failed", result.stderr)
                self.assertTrue(config.is_file())
                self.assertTrue(marker.is_file())

        result = self.run_script(app, "remove", DELETE_DATA="true")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(config.exists())
        self.assertFalse(marker.exists())


    def test_piped_rejects_a_running_proxy_from_a_stale_path(self):
        result = self.run_script("piped", MOCK_STALE_PROXY="1")
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("does not match deployed path", result.stdout + result.stderr)
        self.assertFalse((self.root / "install/.piped.lock").exists())

    def test_piped_publication_failure_receipt_survives_rollback(self):
        result = self.run_script("piped", MOCK_LINKED_JAR="1")
        self.assertNotEqual(result.returncode, 0)
        receipts = [json.loads(line.removeprefix("AF_DIAG_FAILURE="))
                    for line in result.stderr.splitlines() if line.startswith("AF_DIAG_FAILURE=")]
        self.assertEqual(len(receipts), 1, result.stderr)
        self.assertEqual(receipts[0]["stage"], "publish_artifacts")
        self.assertEqual(receipts[0]["summary"], "Could not publish piped.jar: expected one hard link, found 2")
        self.assertFalse((self.root / "install/.piped.lock").exists())


    def test_piped_apache_configuration_parses(self):
        import signal
        import socket
        import time
        import urllib.request

        def terminate_process_group(proc):
            if proc is None or proc.poll() is not None:
                return
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                return
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait(timeout=5)

        result = self.run_script("piped")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        config = self.root / "etc/piped/httpd.conf"
        text = config.read_text()
        self.assertNotRegex(text, r"(?m)^ErrorLog\s+(?:/proc/self/fd/|/dev/std)")
        self.assertRegex(text, r'(?m)^ErrorLog\s+"\|\|/bin/cat"$')
        apache = shutil.which("apache2", path=os.environ.get("PATH", "") + ":/usr/sbin:/sbin")
        if apache:
            (self.root / "etc/apache2").mkdir()
            shutil.copyfile("/etc/mime.types", self.root / "etc/mime.types")
            syntax = subprocess.run([apache, "-t", "-f", str(config)], text=True, capture_output=True)
            self.assertEqual(syntax.returncode, 0, syntax.stdout + syntax.stderr)

            # Under systemd, stdout/stderr are connected to the journal AF_UNIX socket.
            # Linux rejects open("/proc/self/fd/2") on a socket with ENXIO (AH00091),
            # so verify Apache actually boots and serves HTTP 200 with a socketpair on fd 1/2.
            with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
                probe.bind(("127.0.0.1", 0))
                free_port = probe.getsockname()[1]

            live_text = re.sub(r"(?m)^Listen 127\.0\.0\.1:[0-9]+$", f"Listen 127.0.0.1:{free_port}", text)
            if os.geteuid() == 0:
                import pwd
                for candidate in ("www-data", "nobody"):
                    try:
                        pw = pwd.getpwnam(candidate)
                        live_text = f"User {pw.pw_name}\nGroup #{pw.pw_gid}\n" + live_text
                        for rel in (
                            "",
                            "etc",
                            "etc/apache2",
                            "etc/piped",
                            "opt",
                            "opt/piped",
                            "opt/piped/frontend",
                            "opt/piped/frontend/dist",
                            "var",
                            "var/lib",
                        ):
                            target = self.root / rel if rel else self.root
                            if target.is_dir():
                                os.chmod(target, 0o755)
                        os.chmod(self.root / "etc/mime.types", 0o644)
                        os.chmod(self.root / "opt/piped/frontend/dist/index.html", 0o644)
                        os.chown(self.root / "var/lib/piped", pw.pw_uid, pw.pw_gid)
                        os.chmod(self.root / "var/lib/piped", 0o755)
                        break
                    except KeyError:
                        continue
            live_conf = self.root / "etc/piped/live-httpd.conf"
            live_conf.write_text(live_text)
            if os.geteuid() == 0:
                os.chmod(live_conf, 0o644)

            # Negative control: /proc/self/fd/2 fails immediately with AH00091 when stderr is a socket.
            bad_conf = self.root / "etc/piped/bad-httpd.conf"
            bad_conf.write_text(re.sub(r'(?m)^ErrorLog\s+.*$', "ErrorLog /proc/self/fd/2", live_text))
            if os.geteuid() == 0:
                os.chmod(bad_conf, 0o644)
            bad_parent, bad_child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
            bad_proc = None
            try:
                bad_proc = subprocess.Popen(
                    [apache, "-f", str(bad_conf), "-DFOREGROUND"],
                    stdout=bad_child,
                    stderr=bad_child,
                    start_new_session=True,
                )
                bad_child.close()
                bad_rc = bad_proc.wait(timeout=5)
                bad_parent.settimeout(1.0)
                bad_chunks = []
                while True:
                    try:
                        chunk = bad_parent.recv(4096)
                        if not chunk:
                            break
                        bad_chunks.append(chunk)
                    except socket.timeout:
                        break
                bad_log = b"".join(bad_chunks).decode("utf-8", errors="replace")
                self.assertNotEqual(bad_rc, 0, "Expected /proc/self/fd/2 to fail on socket stderr")
                self.assertIn("AH00091", bad_log)
            finally:
                terminate_process_group(bad_proc)
                bad_parent.close()
                bad_child.close()

            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            parent_sock, child_sock = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
            proc = None
            try:
                proc = subprocess.Popen(
                    [apache, "-f", str(live_conf), "-DFOREGROUND"],
                    stdout=child_sock,
                    stderr=child_sock,
                    start_new_session=True,
                )
                child_sock.close()
                body = None
                last_err = None
                for _ in range(50):
                    if proc.poll() is not None:
                        break
                    try:
                        with opener.open(f"http://127.0.0.1:{free_port}/", timeout=1) as resp:
                            if resp.status == 200:
                                body = resp.read().decode("utf-8", errors="replace")
                                break
                    except Exception as exc:
                        last_err = exc
                        time.sleep(0.1)
                self.assertIsNone(proc.poll(), f"Apache exited early with code {proc.poll()}")
                self.assertEqual(body, "Piped frontend", f"Apache did not serve HTTP 200 (last_err={last_err})")
            finally:
                terminate_process_group(proc)
                child_sock.close()
                parent_sock.close()
        else:
            depth = 0
            for line in text.splitlines():
                directive = line.strip()
                if directive.startswith("<VirtualHost"):
                    self.assertRegex(directive, r"^<VirtualHost\s+[^<>]+>$")
                    depth += 1
                    self.assertEqual(depth, 1, "Nested VirtualHost")
                elif directive.startswith("</VirtualHost"):
                    self.assertEqual(directive, "</VirtualHost>")
                    depth -= 1
                    self.assertEqual(depth, 0, "Unmatched VirtualHost close")
            self.assertEqual(depth, 0, "Unclosed VirtualHost")
            self.assertRegex(text, r"(?m)^Listen 127\.0\.0\.1:[0-9]+$")
            for route in ("api", "proxy"):
                for directive in ("ProxyPass", "ProxyPassReverse"):
                    self.assertRegex(text, rf"(?m)^{directive} /{route}/ http://127\.0\.0\.1:[0-9]+/$")
            for module in ("mpm_event", "authz_core", "dir", "mime", "proxy", "proxy_http"):
                self.assertRegex(text, rf"(?m)^LoadModule {module}_module /\S*/mod_{module}\.so$")

    def test_youtube_units_avoid_bidirectional_restart_coupling(self):
        for app, main_unit, deps in (
            ("piped", "af-piped.service", ("af-piped-api.service", "af-piped-proxy.service")),
            ("invidious", "af-invidious.service", ("af-invidious-companion.service",)),
        ):
            with self.subTest(app=app):
                for existing in (self.root / "etc/systemd/system").glob("*.service"):
                    existing.unlink()
                result = self.run_script(app)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                for unit in (main_unit, *deps):
                    unit_text = (self.root / "etc/systemd/system" / unit).read_text()
                    self.assertNotIn("PartOf=", unit_text, f"{unit} should not couple restarts via PartOf=")
                    self.assertNotIn("Requires=", unit_text, f"{unit} should use Wants= instead of Requires=")
                main_text = (self.root / "etc/systemd/system" / main_unit).read_text()
                expected_deps = " ".join(deps)
                self.assertIn(f"After=network-online.target postgresql.service {expected_deps}\n", main_text)
                self.assertIn(f"Wants=network-online.target postgresql.service {expected_deps}\n", main_text)

    def test_piped_startup_crash_loop_fails_fast_with_journal_and_clean_rollback(self):
        result = self.run_script("piped", MOCK_FAIL_HTTP="1", MOCK_CRASH_LOOP_UNIT="af-piped.service")
        self.assertNotEqual(result.returncode, 0)
        receipts = [
            json.loads(line.removeprefix("AF_DIAG_FAILURE="))
            for line in result.stderr.splitlines()
            if line.startswith("AF_DIAG_FAILURE=")
        ]
        self.assertEqual(len(receipts), 1, result.stderr)
        self.assertEqual(receipts[0]["stage"], "activate")
        self.assertIn("af-piped.service exits during startup", receipts[0]["summary"])
        # Baseline 0 plus 3 restarts: stopped early instead of waiting out 30 polls.
        self.assertEqual((self.root / "systemd-state/af-piped.restarts").read_text().strip(), "3")
        log_text = (self.root / "var/log/aetherflow/install-piped.log").read_text()
        self.assertIn("--- last af-piped.service output ---", log_text)
        self.assertIn("AH00091: fixture journal line", log_text)
        commands = (self.root / "commands").read_text()
        self.assertIn("systemctl disable af-piped.service", commands)
        self.assertIn("systemctl reset-failed af-piped.service af-piped-api.service af-piped-proxy.service", commands)
        self.assertFalse((self.root / "etc/systemd/system/af-piped.service").exists())
        self.assertFalse((self.root / "install/.piped.lock").exists())

    def test_piped_failed_unit_state_fails_fast_immediately(self):
        result = self.run_script("piped", MOCK_FAIL_HTTP="1", MOCK_FAILED_UNIT="af-piped.service")
        self.assertNotEqual(result.returncode, 0)
        receipts = [
            json.loads(line.removeprefix("AF_DIAG_FAILURE="))
            for line in result.stderr.splitlines()
            if line.startswith("AF_DIAG_FAILURE=")
        ]
        self.assertEqual(len(receipts), 1, result.stderr)
        self.assertEqual(receipts[0]["stage"], "activate")
        self.assertIn("af-piped.service entered failed state", receipts[0]["summary"])
        log_text = (self.root / "var/log/aetherflow/install-piped.log").read_text()
        self.assertIn("--- last af-piped.service output ---", log_text)
        self.assertFalse((self.root / "install/.piped.lock").exists())

    def test_piped_activate_checks_each_companion_unit_individually(self):
        result = self.run_script("piped", MOCK_INACTIVE_UNIT="af-piped-proxy.service")
        self.assertNotEqual(result.returncode, 0)
        receipts = [
            json.loads(line.removeprefix("AF_DIAG_FAILURE="))
            for line in result.stderr.splitlines()
            if line.startswith("AF_DIAG_FAILURE=")
        ]
        self.assertEqual(len(receipts), 1, result.stderr)
        self.assertEqual(receipts[0]["stage"], "activate")
        self.assertIn("af-piped-proxy.service is not active after startup", receipts[0]["summary"])
        log_text = (self.root / "var/log/aetherflow/install-piped.log").read_text()
        self.assertIn("--- last af-piped-proxy.service output ---", log_text)
        self.assertFalse((self.root / "install/.piped.lock").exists())


    @unittest.skipUnless(shutil.which("jq"), "Requires jq")
    def test_asset_digest_is_required_and_verified(self):
        import hashlib
        data = b"verified upstream binary"
        (self.root / "asset").write_bytes(data)
        metadata = {"assets": [{"name": "binary.tar.gz", "browser_download_url":
                    "https://github.com/iv-org/invidious-companion/releases/download/release-master/binary.tar.gz",
                    "digest": "sha256:" + hashlib.sha256(data).hexdigest()}]}
        script = f'source "{self.root}/common.sh"\nsource "{self.root}/youtube-common.sh"\n' + r'''
curl() {
    if [[ "$*" == *api.github.com* ]]; then cat "$TEST_ROOT/metadata.json";
    else cp "$TEST_ROOT/asset" "${@: -1}"; fi
}
youtube_asset iv-org/invidious-companion release-master binary.tar.gz "$TEST_ROOT/output"
'''
        for digest, succeeds in ((metadata["assets"][0]["digest"], True), ("sha256:" + "0" * 64, False), (None, False)):
            with self.subTest(digest=digest):
                metadata["assets"][0]["digest"] = digest
                (self.root / "metadata.json").write_text(json.dumps(metadata))
                result = subprocess.run(["bash", "-c", script], text=True, capture_output=True,
                                        env=dict(os.environ, TEST_ROOT=str(self.root), PATH=self.command_path))
                self.assertEqual(result.returncode == 0, succeeds, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
