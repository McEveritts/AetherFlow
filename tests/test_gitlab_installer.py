#!/usr/bin/env python3
"""GitLab install, upgrade, repair, failure and removal flows against a synthetic host."""

from __future__ import annotations

import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import (  # noqa: E402
    find_unrebased_host_paths,
    rebase_host_paths,
    shell_mock,
    stage_common_sh_into,
)

MASTER_PASS = "correct-horse-battery-9"
FINGERPRINT = "F6403F6544A38863DAA0B6E03F01618A51312F3F"

# One program stands in for every host command. It keeps package, service and
# account state in a JSON file. Queries and simple flags are answered in shell,
# because an install makes well over a hundred of them; the rest goes to FAKE_GITLAB.
FAKE_HOST = shell_mock(r"""
name=${0##*/}
CALL_LOG=$FAKE_ROOT/calls.jsonl
state=$FAKE_ROOT/state.json
unit=$FAKE_ROOT/usr/lib/systemd/system/gitlab-runsvdir.service
log_call "$name" "$@"

# get INDENT KEY: print a value from the state file, which has one key per line.
# Top-level keys are indented by one space, accounts by two and list items have no key.
get() {
    while IFS= read -r line; do
        case $line in
            "$1\"$2\": "*)
                line=${line#*": "} line=${line%,} line=${line#\"}
                printf '%s\n' "${line%\"}"
                return ;;
        esac
    done < "$state"
    return 1
}
set_flag() { /usr/bin/sed -i "s/^ \"$1\": [a-z]*/ \"$1\": $2/" "$state"; }
running() { [ "$(get ' ' running)" = true ]; }
last_word() { for word; do :; done; printf '%s\n' "$word"; }

case $name in
    apt-get)
        case " $* " in *' update '*) exit 0 ;; esac ;;
    apt-cache)
        while IFS= read -r line; do
            case $line in
                ' "available": '*) listed=1 ;;
                '  "'*)
                    line=${line#*\"}
                    [ -z "${listed:-}" ] ||
                        echo " gitlab-ce | ${line%%\"*} | https://packages.gitlab.com trixie/main amd64 Packages" ;;
                *) listed= ;;
            esac
        done < "$state"
        exit 0 ;;
    apt-mark)
        [ "$1" = hold ] && set_flag held true || set_flag held false
        exit 0 ;;
    dpkg)
        [ "$1" != --print-architecture ] || { echo amd64; exit 0; }
        compare_versions "$@" ;;
    dpkg-query)
        status=$(get ' ' status)
        [ "$(last_word "$@")" = gitlab-ce ] && [ "$status" != not-installed ] || exit 1
        for word; do
            case $word in -f=*) print_dpkg_format "${word#-f=}" "$status" "$(get ' ' version)" ;; esac
        done
        exit 0 ;;
    systemctl)
        case $1 in
            stop)
                [ -e "$unit" ] || { echo 'Failed to stop gitlab-runsvdir.service: Unit not loaded.' >&2; exit 5; }
                set_flag running false ;;
            start) [ ! -e "$unit" ] || set_flag running true ;;
            is-active)
                running && active=active code=0 || active=inactive code=3
                case " $* " in *' --quiet '*) ;; *) echo "$active" ;; esac
                exit "$code" ;;
            show)
                running && active=active sub=running pid=42 || active=inactive sub=dead pid=0
                [ -e "$unit" ] && load=loaded || load=not-found
                for word; do
                    case $word in
                        --property=LoadState) echo "LoadState=$load" ;;
                        --property=ActiveState) echo "ActiveState=$active" ;;
                        --property=SubState) echo "SubState=$sub" ;;
                        --property=MainPID) echo "MainPID=$pid" ;;
                        --property=UnitFileState) echo UnitFileState=disabled ;;
                        --property=*) echo "${word#--property=}=" ;;
                    esac
                done ;;
        esac
        exit 0 ;;
    gitlab-psql)
        running || exit 2
        case $(last_word "$@") in
            'SELECT 1') echo 1 ;;
            *'= 4'*) get ' ' failed ;;
            *) get ' ' pending ;;
        esac
        exit 0 ;;
    curl) running && exit 0 || exit 7 ;;
    gpg)
        echo 'pub:-:4096:1:3F01618A51312F3F:::::::::'
        echo "fpr:::::::::$(get ' ' fingerprint):"
        echo 'sub:::::::'
        echo 'fpr:::::::::AAAA:'
        exit 0 ;;
    getent)
        home=$(get '  ' "$2") || exit 2
        echo "$2:x:998:998::$home:/bin/sh"
        exit 0 ;;
    sshd) printf 'port 2222\naddressfamily any\n'; exit 0 ;;
    systemd-detect-virt) exit 1 ;;
    chown) exit 0 ;;
esac
exec "$FAKE_ROOT/fake-gitlab" "$name" "$@"
""")

# The commands that change packages, services and accounts, with the rules GitLab's package enforces.
FAKE_GITLAB = r'''#!/usr/bin/python3 -IS
import json, os, sys
from pathlib import Path

root = Path(os.environ["FAKE_ROOT"])
state_path = root / "state.json"
state = json.loads(state_path.read_text())
name, args = sys.argv[1], sys.argv[2:]


def finish(code=0, out="", err=""):
    state_path.write_text(json.dumps(state, indent=1))
    sys.stdout.write(out)
    sys.stderr.write(err)
    sys.exit(code)


def series(version):
    major, minor = version.split(".")[:2]
    return int(major), int(minor)


def skips_required_stop(old, new):
    major, minor = series(old)
    while True:
        minor += 1
        if minor > 11:
            major, minor = major + 1, 0
        if (major, minor) >= series(new):
            return False
        if minor in (2, 5, 8, 11):
            return True


def write(path, text=""):
    path = root / path
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


if name == "apt-get":
    packages = [a for a in args if a.startswith("gitlab-ce")]
    if not packages:
        if "install" in args and state["status"] == "half-configured":
            # apt finishes pending packages whatever it was asked to install.
            state["status"] = "installed"
        finish()
    held_ok = "--allow-change-held-packages" in args
    if state["held"] and not held_ok:
        finish(100, "E: Held packages were changed and -y was used without --allow-change-held-packages.\n")
    if "remove" in args or "purge" in args:
        # Like dpkg, "remove" remembers the package until it is purged.
        state["status"] = "not-installed" if "purge" in args else "config-files"
        finish()
    new, old = packages[0].split("=")[1], state["version"]
    if state["status"] == "half-configured":
        state["status"] = "installed"
        finish()
    if state["status"] == "installed":
        skip_backup = (root / "etc/gitlab/skip-auto-backup").exists()
        if new != old and skips_required_stop(old, new):
            finish(100, "gitlab preinstall: It is required to upgrade step by step.\n")
        if not state["running"] and not skip_backup:
            finish(100, "gitlab preinstall: Database backup failed!\n")
    state["version"], state["status"] = new, "installed"
    for tool in ("gitlab-ctl", "gitlab-psql", "gitlab-rails"):
        link = root / "opt/gitlab/bin" / tool
        link.parent.mkdir(parents=True, exist_ok=True)
        if not link.exists():
            link.symlink_to(root / "bin/apt-get")
    if state.get("fail_configure") == new:
        state["status"] = "half-configured"
        state["fail_configure"] = ""
        finish(100, "dpkg: error processing package gitlab-ce (--configure):\n")
    finish()

if name == "gitlab-ctl":
    if args[0] == "stop":
        state["running"] = False
    if args[0] == "start":
        state["running"] = not state.get("broken", False)
    if args[0] == "reconfigure":
        write("usr/lib/systemd/system/gitlab-runsvdir.service", "[Service]\n")
        write("etc/gitlab/gitlab-secrets.json", "{}")
        write("var/opt/gitlab/postgresql/data/PG_VERSION", "17\n")
        write("var/log/gitlab/reconfigure/1.log")
        if not state["accounts"]:
            write("etc/gitlab/initial_root_password", "# note\nPassword: generated-by-gitlab=\n")
        state["accounts"] = {"git": str(root / "var/opt/gitlab"), "gitlab-psql": str(root / "var/opt/gitlab/postgresql")}
        link = root / "etc/sysctl.d/90-omnibus-gitlab-kernel.shmall.conf"
        link.parent.mkdir(parents=True, exist_ok=True)
        if not link.is_symlink():
            link.symlink_to(root / "opt/gitlab/embedded/etc/90-omnibus-gitlab-kernel.shmall.conf")
        state["running"] = True
        if state.get("fail_reconfigure"):
            finish(1)
    finish()

if name == "gitlab-rails":
    sys.stdin.read()
    state["root_password"] = os.environ.get("AF_GITLAB_ROOT_PASSWORD")
    finish(out=f"AF_RESULT {state['password_result']} root\n")

if name in ("userdel", "groupdel"):
    state["accounts"].pop(args[-1], None)
    finish()

raise SystemExit(f"unexpected host command: {name} {args}")
'''

FAKE_COMMANDS = (
    "apt-cache", "apt-mark", "dpkg", "dpkg-query", "systemctl", "curl", "gpg", "getent",
    "userdel", "groupdel", "sshd", "systemd-detect-virt", "chown",
)

# common.sh resets PATH, so the fakes are put first again before anything runs.
STUBS = r'''
export PATH="${FAKE_ROOT}/bin:/usr/bin:/bin"
require_root() { :; }
check_disk_space() { :; }
wait_for_service_ready() { :; }
install_apt_signing_key() { printf 'key\n' > "$2"; }
get_base_domain() { printf '%s\n' "${FAKE_BASE_DOMAIN:-}"; }
'''


class FakeHost:
    def __init__(self, test, **state):
        self.root = Path(tempfile.mkdtemp(prefix="af-gitlab-")).resolve()
        test.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        self.set(**{
            "version": "", "status": "not-installed", "held": False, "running": False,
            "accounts": {}, "available": ["19.5.3-ce.0", "19.6.1-ce.0", "19.7.0-ce.0", "19.7.0-rc42.ce.0"],
            "pending": 0, "failed": 0, "password_result": "accepted", "fingerprint": FINGERPRINT, **state,
        })
        for directory in ("etc/apt/sources.list.d", "etc/apt/keyrings", "etc/sysctl.d", "etc/systemd/system",
                          "opt/AetherFlow/logs", "var/lib/aetherflow", "var/cache/apt/archives", "install", "bin"):
            (self.root / directory).mkdir(parents=True)
        self.write("etc/os-release", "ID=debian\nVERSION_CODENAME=trixie\n")
        self.write("proc/meminfo", "MemTotal: 8000000 kB\nSwapTotal: 0 kB\n")
        fake = self.root / "bin/apt-get"
        fake.write_text(FAKE_HOST)
        fake.chmod(0o755)
        fake_gitlab = self.root / "fake-gitlab"
        fake_gitlab.write_text(FAKE_GITLAB)
        fake_gitlab.chmod(0o755)
        for command in FAKE_COMMANDS:
            (self.root / "bin" / command).symlink_to(fake)
        stage_common_sh_into(self.root / "packages", rebase_root=self.root)
        for action in ("install", "remove"):
            source = (ROOT / f"packages/package/{action}/{action}package-gitlab").read_text()
            source = rebase_host_paths(source, self.root).replace("/proc/meminfo", f"{self.root}/proc/meminfo")
            test.assertEqual(find_unrebased_host_paths(source, self.root), [])
            test.assertEqual(source.count("\nrequire_root\n"), 1)
            target = self.root / f"packages/package/{action}/{action}package-gitlab"
            target.parent.mkdir(parents=True)
            target.write_text(source.replace("\nrequire_root\n", f"\n{STUBS}\nrequire_root\n"))

    @property
    def state(self):
        return json.loads((self.root / "state.json").read_text())

    def set(self, **changes):
        path = self.root / "state.json"
        state = json.loads(path.read_text()) if path.exists() else {}
        path.write_text(json.dumps({**state, **changes}, indent=1))

    def path(self, relative):
        return self.root / relative

    def write(self, relative, text):
        self.path(relative).parent.mkdir(parents=True, exist_ok=True)
        self.path(relative).write_text(text)

    def calls(self, *prefix):
        log = self.path("calls.jsonl")
        lines = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
        return [line for line in lines if line[:len(prefix)] == list(prefix)]

    def installed_versions(self):
        """GitLab versions APT was asked to install, in order."""
        return [arg.split("=")[1] for call in self.calls("apt-get") for arg in call if arg.startswith("gitlab-ce=")]

    def run(self, action="install", **extra):
        self.path("calls.jsonl").unlink(missing_ok=True)
        script = "remove" if action == "remove" else "install"
        env = {k: v for k, v in os.environ.items() if not k.startswith(("AF_", "AETHERFLOW_", "GITLAB_"))}
        for key in ("LOCK_DIR", "LOGFILE", "DELETE_DATA", "EXTERNAL_URL"):
            env.pop(key, None)
        env.update({
            "PATH": f"{self.root}/bin:/usr/bin:/bin",
            "FAKE_ROOT": str(self.root),
            "LOCK_DIR": str(self.root / "install"),
            "AF_TRANSACTION_ROOT": str(self.root / "var/backups/tx"),
            "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
            "AETHERFLOW_SKIP_ENV_FILES": "1",
            "AF_PACKAGE_ACTION": action,
            "AF_APP_PORT": "8470",
            "AF_GITLAB_POLL_SECONDS": "0.05",
            "AF_GITLAB_SERVICE_WAIT_SECONDS": "1",
            "AF_GITLAB_MIGRATION_WAIT_SECONDS": "1",
            "MASTER_USER": "admin",
            "MASTER_PASS": MASTER_PASS,
            **extra,
        })
        return subprocess.run(
            ["bash", str(self.path(f"packages/package/{script}/{script}package-gitlab"))],
            env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120,
        )


class GitLabInstallerTests(unittest.TestCase):
    def ok(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout + result.stderr

    def failed(self, result, message):
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0, output)
        self.assertIn(message, output)
        return output

    def installed(self, version="19.7.0-ce.0", **state):
        host = FakeHost(self, available=[version], **state)
        self.ok(host.run())
        return host

    def test_fresh_install_is_private_held_and_signs_in_with_the_aetherflow_password(self):
        host = FakeHost(self)
        output = self.ok(host.run(FAKE_BASE_DOMAIN="example.test"))
        self.assertIn("https://gitlab.example.test", output)
        self.assertEqual(host.installed_versions(), ["19.7.0-ce.0"])
        self.assertTrue(host.state["held"])

        config = host.path("etc/gitlab/gitlab.rb")
        self.assertEqual(stat.S_IMODE(config.stat().st_mode), 0o600)
        text = config.read_text()
        for line in (
            "external_url 'https://gitlab.example.test'",
            "gitlab_rails['nginx']['listen_addresses'] = ['127.0.0.1']",
            "gitlab_rails['nginx']['listen_port'] = 8470",
            "gitlab_rails['nginx']['listen_https'] = false",
            "gitlab_rails['gitlab_shell_ssh_port'] = 2222",
            "letsencrypt['enable'] = false",
            "puma['listen'] = ''",
            "puma['worker_processes'] = 2",
            "nginx['status'] = { 'enable' => false }",
            "gitaly['configuration'] = { prometheus_listen_addr: '' }",
            "prometheus_monitoring['enable'] = false",
        ):
            self.assertIn(line + "\n", text)

        self.assertEqual(host.state["root_password"], MASTER_PASS)
        self.assertFalse(host.path("etc/gitlab/initial_root_password").exists())
        self.assertFalse(host.path("opt/AetherFlow/logs/gitlab_credentials.txt").exists())
        logs = "".join(p.read_text() for p in host.path("var/log/aetherflow").glob("*.log"))
        self.assertNotIn(MASTER_PASS, output + logs + host.path("calls.jsonl").read_text())

        self.assertEqual(host.path("var/lib/gitlab/.af-version").read_text().strip(), "19.7.0-ce.0")
        self.assertTrue(host.path("install/.gitlab.lock").exists())
        self.assertFalse(host.path("var/lib/aetherflow/gitlab").exists())

    def test_generated_password_is_kept_when_gitlab_rejects_the_aetherflow_one(self):
        host = self.installed(password_result="rejected")
        credentials = host.path("opt/AetherFlow/logs/gitlab_credentials.txt")
        self.assertEqual(stat.S_IMODE(credentials.stat().st_mode), 0o600)
        self.assertIn("password: generated-by-gitlab=\n", credentials.read_text())

    def test_failed_first_install_leaves_nothing_behind(self):
        host = FakeHost(self, fail_reconfigure=True)
        result = host.run()
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("incomplete", result.stdout + result.stderr)
        self.assertEqual(list(host.path("var/backups/tx").iterdir()), [])
        self.assertEqual(host.state["status"], "not-installed")
        self.assertEqual(host.state["accounts"], {})
        self.assertFalse(host.state["running"])
        for path in ("opt/gitlab", "etc/gitlab", "var/opt/gitlab", "var/log/gitlab", "var/lib/gitlab",
                     "etc/apt/sources.list.d/gitlab-ce.list", "etc/apt/keyrings/gitlab-ce.gpg",
                     "usr/lib/systemd/system/gitlab-runsvdir.service", "install/.gitlab.lock",
                     "var/lib/aetherflow/gitlab"):
            self.assertFalse(host.path(path).exists(), path)
        self.assertEqual(list(host.path("etc/sysctl.d").iterdir()), [])

    def test_small_servers_are_refused_or_given_a_smaller_setup(self):
        host = FakeHost(self)
        host.write("proc/meminfo", "MemTotal: 2000000 kB\nSwapTotal: 1000000 kB\n")
        self.failed(host.run(), "at least 4 GB of memory")
        self.assertEqual(host.calls("apt-get"), [])
        host.write("proc/meminfo", "MemTotal: 4000000 kB\nSwapTotal: 0 kB\n")
        self.ok(host.run())
        self.assertIn("puma['worker_processes'] = 0\n", host.path("etc/gitlab/gitlab.rb").read_text())

    def test_installer_refuses_an_unexpected_signing_key(self):
        host = FakeHost(self, fingerprint="0" * 40)
        self.failed(host.run(), "does not match the expected fingerprint")
        self.assertEqual(host.installed_versions(), [])
        self.assertFalse(host.path("etc/apt/sources.list.d/gitlab-ce.list").exists())

    def test_signing_key_download_is_pinned(self):
        # The fake host replaces the key download, so check the real verifier here.
        installer = (ROOT / "packages/package/install/installpackage-gitlab").read_text()
        url = re.search(r'^APT_KEY_URL="([^"]+)"$', installer, re.M).group(1)
        key = Path(self.enterContext(tempfile.TemporaryDirectory())) / "gitlab.asc"
        key.write_text("not GitLab's key\n")
        result = subprocess.run(
            ["bash", "-c", 'source "$1"; verify_download_sha256 "$2" gitlab "$3"', "_",
             str(ROOT / "packages/common.sh"), str(key), url],
            env={"PATH": os.environ["PATH"], "HOME": str(key.parent), "AF_SKIP_COMMON_INIT": "1"},
            capture_output=True, text=True, timeout=60,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"{url} SHA-256 digest mismatch", result.stdout + result.stderr)

    def test_installer_and_remover_leave_a_foreign_gitlab_alone(self):
        host = FakeHost(self, version="19.6.1-ce.0", status="installed", running=True)
        host.write("etc/gitlab/gitlab.rb", "external_url 'https://git.example.test'\n")
        host.write("etc/gitlab/gitlab-secrets.json", "{}")
        self.failed(host.run(), "AetherFlow did not create")
        self.failed(host.run("remove", DELETE_DATA="true"), "will not remove it")
        self.assertEqual(host.path("etc/gitlab/gitlab.rb").read_text(), "external_url 'https://git.example.test'\n")
        self.assertTrue(host.state["running"])
        self.assertEqual(host.calls("apt-get"), [])

    def test_update_passes_through_every_required_version_without_stopping_gitlab(self):
        host = self.installed("18.3.1-ce.0")
        host.set(available=[
            "18.3.1-ce.0", "18.4.0-ce.0", "18.5.0-ce.0", "18.5.10-ce.0", "18.5.9-ce.0", "18.8.4-ce.0", "18.9.0-ce.0",
            "18.11.2-ce.0", "19.0.1-ce.0", "19.2.3-ce.0", "19.5.3-ce.0", "19.6.1-ce.0", "19.7.0-ce.0",
        ])
        self.ok(host.run("update", AF_TARGET_VERSION="19.7.0-ce.0"))
        self.assertEqual(host.installed_versions(), [
            "18.5.10-ce.0", "18.8.4-ce.0", "18.11.2-ce.0", "19.2.3-ce.0", "19.5.3-ce.0", "19.7.0-ce.0",
        ])
        self.assertEqual(host.calls("systemctl", "stop"), [])
        self.assertEqual(host.path("var/lib/gitlab/.af-version").read_text().strip(), "19.7.0-ce.0")

    def test_long_update_stops_between_versions_and_resumes(self):
        host = self.installed("19.4.0-ce.0")
        host.set(available=["19.4.0-ce.0", "19.5.3-ce.0", "19.7.0-ce.0"])
        self.failed(host.run("update", AF_TARGET_VERSION="19.7.0-ce.0", AF_GITLAB_UPGRADE_STEP_BUDGET="-1"),
                    "GitLab reached 19.5.3-ce.0")
        self.assertEqual((host.state["version"], host.state["held"], host.state["running"]), ("19.5.3-ce.0", True, True))
        self.ok(host.run("update", AF_TARGET_VERSION="19.7.0-ce.0"))
        self.assertEqual(host.installed_versions(), ["19.7.0-ce.0"])

    def test_update_waits_for_background_migrations(self):
        host = self.installed("19.6.1-ce.0")
        host.set(available=["19.6.1-ce.0", "19.7.0-ce.0"], pending=3)
        self.failed(host.run("update", AF_TARGET_VERSION="19.7.0-ce.0"), "still finishing 3 background migration(s)")
        host.set(failed=1)
        self.failed(host.run("update", AF_TARGET_VERSION="19.7.0-ce.0"), "1 GitLab background migration(s) failed")
        self.assertEqual(host.installed_versions(), [])
        self.assertEqual((host.state["version"], host.state["running"]), ("19.6.1-ce.0", True))
        self.assertTrue(host.path("install/.gitlab.lock").exists())

    def test_interrupted_migration_is_finished_by_the_next_run_and_never_downgraded(self):
        host = self.installed("19.6.1-ce.0")
        host.set(available=["19.6.1-ce.0", "19.7.0-ce.0"], fail_configure="19.7.0-ce.0")
        self.failed(host.run("update", AF_TARGET_VERSION="19.7.0-ce.0"), "cannot go back")
        self.assertEqual(host.installed_versions(), ["19.7.0-ce.0"])
        self.assertEqual((host.state["version"], host.state["held"]), ("19.7.0-ce.0", True))
        output = self.ok(host.run("update", AF_TARGET_VERSION="19.7.0-ce.0"))
        self.assertIn("Finishing the interrupted setup of GitLab 19.7.0-ce.0", output)
        self.assertEqual(host.state["status"], "installed")
        self.failed(host.run("update", AF_TARGET_VERSION="19.6.1-ce.0"), "cannot be downgraded")

    def test_repair_keeps_operator_settings_and_accounts(self):
        host = self.installed()
        config = host.path("etc/gitlab/gitlab.rb")
        config.write_text(config.read_text().replace("puma['worker_processes'] = 2", "puma['worker_processes'] = 4")
                          + "gitlab_rails['smtp_enable'] = true\n")
        host.set(running=False, broken=False, root_password=None)
        self.ok(host.run("reinstall", AF_APP_PORT="8471", FAKE_BASE_DOMAIN="example.test"))
        text = config.read_text()
        self.assertIn("gitlab_rails['nginx']['listen_port'] = 8471\n", text)
        self.assertNotIn("8470", text)
        self.assertEqual(text.count("AetherFlow managed settings"), 2)
        self.assertIn("puma['worker_processes'] = 4\n", text)
        self.assertTrue(text.endswith("gitlab_rails['smtp_enable'] = true\n"))
        self.assertIsNone(host.state["root_password"])
        self.assertFalse(host.path("etc/gitlab/skip-auto-backup").exists())
        self.assertIn("--reinstall", [arg for call in host.calls("apt-get") for arg in call])

    def test_removal_keeps_data_until_asked_and_reinstall_matches_its_version(self):
        host = self.installed("19.5.3-ce.0")
        self.ok(host.run("remove"))
        self.assertEqual((host.state["status"], host.state["running"], host.state["held"]), ("config-files", False, False))
        self.assertIn("git", host.state["accounts"])
        for path in ("etc/gitlab/gitlab-secrets.json", "etc/gitlab/gitlab.rb", "var/opt/gitlab/postgresql/data", "var/lib/gitlab/.af-version"):
            self.assertTrue(host.path(path).exists(), path)
        for path in ("opt/gitlab", "usr/lib/systemd/system/gitlab-runsvdir.service", "etc/apt/sources.list.d/gitlab-ce.list", "install/.gitlab.lock"):
            self.assertFalse(host.path(path).exists(), path)

        host.set(available=["19.5.3-ce.0", "19.7.0-ce.0"], root_password=None)
        self.ok(host.run())
        self.assertEqual(host.installed_versions(), ["19.5.3-ce.0"])
        self.assertIsNone(host.state["root_password"])

        self.ok(host.run("remove", DELETE_DATA="true"))
        self.assertEqual(host.state["accounts"], {})
        self.assertEqual(host.state["status"], "not-installed")
        for path in ("opt/gitlab", "etc/gitlab", "var/opt/gitlab", "var/log/gitlab", "var/lib/gitlab", "var/lib/aetherflow/gitlab"):
            self.assertFalse(host.path(path).exists(), path)


if __name__ == "__main__":
    unittest.main()
