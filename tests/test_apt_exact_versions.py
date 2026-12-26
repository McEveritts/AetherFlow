"""Synthetic regression tests for exact APT version pinning, receipts, and rollback."""

import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from tests.installer_test_helpers import (
    ROOT,
    find_unrebased_host_paths,
    read_common_sh_source,
    rebase_host_paths,
    shell_mock,
)


APT_AUTOMATION_PATH = ROOT / "config/package_automation.json"
INSTALL_DIR = ROOT / "packages/package/install"


class SyntheticAptEnvironment:
    """Isolated temp filesystem with synthetic apt-get, dpkg-query, dpkg, and systemctl shims.

    Never touches host APT or dpkg state.
    """

    def __init__(self, repo_versions, installed=None, apt_behavior=None):
        self._tmp = tempfile.TemporaryDirectory(prefix="af-apt-exact-")
        self.root = Path(self._tmp.name)
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir(parents=True, exist_ok=True)
        self.state_path = self.root / "dpkg-state.json"
        self.repo_path = self.root / "apt-repo.json"
        self.log_path = self.root / "commands.jsonl"
        self.behavior_path = self.root / "apt-behavior.json"

        for rel in (
            "install",
            "etc/Swizzin",
            "etc/apt/preferences.d",
            "etc/apt/sources.list.d",
            "etc/apt/keyrings",
            "etc/default",
            "etc/deluge",
            "etc/grafana",
            "etc/jellyfin",
            "etc/netdata",
            "etc/novnc",
            "etc/sysctl.d",
            "etc/systemd/system",
            "etc/tailscale",
            "etc/transmission-daemon",
            "etc/wireguard",
            "home",
            "mnt",
            "opt/emby-server",
            "root",
            "run",
            "srv",
            "var/backups/aetherflow-recovery",
            "var/backups/tx-root",
            "var/cache",
            "var/lib/aetherflow/apt-reinstall-required",
            "var/lib/deluge",
            "var/lib/grafana",
            "var/lib/jellyfin",
            "var/lib/kasmvnc",
            "var/lib/netdata",
            "var/lib/quassel",
            "var/lib/tailscale",
            "var/lib/transmission",
            "var/lib/transmission-daemon",
            "var/log/aetherflow",
            "var/log/deluge",
            "var/log/quassel",
            "var/tmp",
            "usr/bin",
            "usr/sbin",
            "usr/libexec",
            "usr/local/bin",
            "usr/local/sbin",
            "usr/local/nodejs/bin",
            "usr/lib/jellyfin",
            "usr/lib/python3/dist-packages/deluge",
            "usr/lib/quassel",
            "usr/lib/transmission",
            "usr/share/deluge",
            "usr/share/jellyfin",
            "usr/share/keyrings",
            "usr/share/quassel",
            "usr/share/transmission/web",
            "tmp/tx-root",
            "tmp/scratch",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

        (self.root / "var").chmod(0o755)
        (self.root / "var/backups").chmod(0o755)
        (self.root / "var/backups/aetherflow-recovery").chmod(0o700)
        (self.root / "var/backups/tx-root").chmod(0o700)
        (self.root / "tmp/tx-root").chmod(0o700)
        (self.root / "etc/aetherflow").mkdir(parents=True, exist_ok=True)

        # Normalize installed dict: pkg -> {"status": "installed", "version": "..."}
        norm_installed = {}
        for pkg, val in (installed or {}).items():
            if isinstance(val, str):
                norm_installed[pkg] = {"status": "installed", "version": val}
            else:
                norm_installed[pkg] = dict(val)
        self.state_path.write_text(json.dumps(norm_installed))
        self.repo_path.write_text(json.dumps(repo_versions))
        self.behavior_path.write_text(json.dumps(apt_behavior or {}))

        # Rebase common.sh into isolated root and keep synthetic bin_dir ahead of system PATH
        self.common_sh = self.root / "packages/common.sh"
        self.common_sh.parent.mkdir(parents=True, exist_ok=True)
        common_text = self.rebase(read_common_sh_source())
        common_text = common_text.replace(
            f'export PATH="{self.root}/usr/local/nodejs/bin:',
            f'export PATH="{self.bin_dir}:{self.root / "usr/sbin"}:{self.root / "usr/bin"}:{self.root}/usr/local/nodejs/bin:',
            1,
        )
        self.common_sh.write_text(common_text)

        self._install_shims()

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        self._tmp.cleanup()

    def rebase(self, text):
        return rebase_host_paths(text, self.root)

    def find_unrebased_paths(self, text):
        return find_unrebased_host_paths(text, self.root)

    def write_executable(self, path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body)
        path.chmod(0o755)
        return path

    def write_dpkg_shim(self, arch="amd64"):
        """Fake the host architecture; everything else asks the real dpkg."""
        self.write_executable(
            self.bin_dir / "dpkg",
            f"""#!/bin/sh
[ "${{1:-}}" != --print-architecture ] || {{ echo {arch}; exit 0; }}
[ ! -x /usr/bin/dpkg ] || exec /usr/bin/dpkg "$@"
""",
        )

    def _install_shims(self):
        # The query and service shims run dozens of times per install, so they are shell, not Python.
        # The dpkg state is one line of json.dumps() output: {"pkg": {"status": "...", "version": "..."}}.
        self.write_executable(
            self.bin_dir / "dpkg-query",
            shell_mock(r"""
format= package= previous=
for arg; do
    case $previous in -f | --showformat) format=$arg previous=; continue ;; esac
    case $arg in
        -f=*) format=${arg#-f=} ;;
        -*) ;;
        *) package=$arg ;;
    esac
    previous=$arg
done
IFS= read -r state < "$AF_SYNTH_DPKG_STATE"
entry=${state#*"\"$package\": {"}
if [ -z "$package" ] || [ "$entry" = "$state" ]; then
    echo "dpkg-query: no packages found matching $package" >&2
    exit 1
fi
entry=${entry%%\}*}
field() {
    case $entry in
        *"\"$1\": \""*) value=${entry#*"\"$1\": \""} value=${value%%\"*} ;;
        *) value=$2 ;;
    esac
}
field status installed; status=$value
field version ''
print_dpkg_format "$format" "$status" "$value"
"""),
        )

        self.write_executable(
            self.bin_dir / "apt-get",
            r"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

log_path = Path(os.environ["AF_SYNTH_LOG"])
with log_path.open("a") as fh:
    fh.write(json.dumps(["apt-get", *sys.argv[1:]]) + "\n")

state_path = Path(os.environ["AF_SYNTH_DPKG_STATE"])
repo = json.loads(Path(os.environ["AF_SYNTH_APT_REPO"]).read_text())
behavior = json.loads(Path(os.environ["AF_SYNTH_APT_BEHAVIOR"]).read_text())
state = json.loads(state_path.read_text())

args = sys.argv[1:]
subcmd = None
allow_downgrades = "--allow-downgrades" in args
specs = []
i = 0
while i < len(args):
    a = args[i]
    if a == "-o" and i + 1 < len(args):
        i += 2
        continue
    if a.startswith("-"):
        i += 1
        continue
    if subcmd is None:
        subcmd = a
    else:
        specs.append(a)
    i += 1

if subcmd == "update":
    sys.exit(0)

if subcmd in ("remove", "purge"):
    fail_remove = set(behavior.get("fail_remove_for", []))
    remove_override = behavior.get("remove_override", {})
    remove_pkgs = [spec.split("=", 1)[0] for spec in specs]
    if len(remove_pkgs) > 1 and behavior.get("batch_remove_override"):
        for pkg, entry in behavior["batch_remove_override"].items():
            if pkg in remove_pkgs:
                if entry is None:
                    state.pop(pkg, None)
                else:
                    state[pkg] = dict(entry)
        state_path.write_text(json.dumps(state))
        if behavior.get("fail_batch_remove"):
            sys.stderr.write("E: Simulated batch APT remove failure\n")
            sys.exit(100)
        sys.exit(0)
    for pkg in remove_pkgs:
        if pkg in fail_remove:
            sys.stderr.write(f"E: Simulated APT remove failure for {pkg}\n")
            sys.exit(100)
    for pkg in remove_pkgs:
        if pkg in remove_override:
            override = remove_override[pkg]
            if override is None:
                state.pop(pkg, None)
            else:
                state[pkg] = dict(override)
        else:
            state.pop(pkg, None)
    state_path.write_text(json.dumps(state))
    sys.exit(0)

if subcmd == "install":
    if behavior.get("fail_install_for"):
        for spec in specs:
            pkg = spec.split("=", 1)[0]
            if pkg in behavior["fail_install_for"]:
                sys.stderr.write(f"E: Simulated APT failure for {spec}\n")
                sys.exit(100)

    pending = {}
    pinned_pkgs = set()
    for spec in specs:
        if spec.endswith(".deb"):
            continue
        if "=" in spec:
            pkg, req_ver = spec.split("=", 1)
            versions = repo.get(pkg, [])
            if req_ver not in versions:
                sys.stderr.write(f"E: Version '{req_ver}' for '{pkg}' was not found\n")
                sys.exit(100)
            chosen = req_ver
            pinned_pkgs.add(pkg)
            # Simulate a buggy repo/apt returning wrong version or non-installed status if configured
            override = behavior.get("install_override", {}).get(pkg)
            if override and not allow_downgrades:
                pending[pkg] = dict(override)
            else:
                pending[pkg] = {"status": "installed", "version": chosen}
        else:
            pkg = spec
            versions = repo.get(pkg)
            if versions:
                # Candidate is always the last version in the list
                chosen = versions[-1]
                override = behavior.get("install_override", {}).get(pkg)
                if override and not allow_downgrades:
                    pending[pkg] = dict(override)
                else:
                    pending[pkg] = {"status": "installed", "version": chosen}
            else:
                # Auxiliary packages like curl/openssl/ca-certificates
                pending[pkg] = {"status": "installed", "version": "1.0-1"}

    # Enforce strict Debian exact-version Depends (`dep (= ver)`):
    # - Fails if dep resolves to a different version than pkg
    # - Fails if dep is not explicitly pinned and its Candidate != ver (real APT non-candidate boundary)
    exact_depends = behavior.get("exact_depends", {})
    for pkg, entry in list(pending.items()):
        ver = entry["version"]
        for dep in exact_depends.get(pkg, []):
            dep_versions = repo.get(dep, [])
            dep_candidate = dep_versions[-1] if dep_versions else None
            if dep in pending:
                if pending[dep]["version"] != ver:
                    sys.stderr.write(
                        f"E: Unmet dependencies: {pkg} : Depends: {dep} (= {ver}) "
                        f"but {pending[dep]['version']} is to be installed\n"
                    )
                    sys.exit(100)
            else:
                if dep_candidate != ver and dep not in pinned_pkgs:
                    sys.stderr.write(
                        f"E: Unmet dependencies: {pkg} : Depends: {dep} (= {ver}) "
                        f"but {dep_candidate} is to be installed\n"
                    )
                    sys.exit(100)
                if ver not in dep_versions:
                    sys.stderr.write(f"E: Version '{ver}' for '{dep}' was not found\n")
                    sys.exit(100)
                override = behavior.get("install_override", {}).get(dep)
                if override and not allow_downgrades:
                    pending[dep] = dict(override)
                else:
                    pending[dep] = {"status": "installed", "version": ver}

    # Optional lockstep companion simulation (e.g., jellyfin pulls jellyfin-server & jellyfin-web)
    for parent_pkg, companions in behavior.get("lockstep_companions", {}).items():
        if parent_pkg in pending:
            ver = pending[parent_pkg]["version"]
            for comp in companions:
                if comp not in pending:
                    pending[comp] = {"status": "installed", "version": ver}

    state.update(pending)
    state_path.write_text(json.dumps(state))
    sys.exit(0)

sys.exit(0)
""",
        )

        # A unit is active while svc-active/<unit> exists.
        (self.root / "svc-active").mkdir()
        self.write_executable(
            self.bin_dir / "systemctl",
            shell_mock(r"""
CALL_LOG=$AF_SYNTH_LOG
log_call systemctl "$@"
services=${AF_SYNTH_DPKG_STATE%/*}/svc-active
IFS= read -r behavior < "$AF_SYNTH_APT_BEHAVIOR"
case $behavior in *'"fail_service": true'*) broken=1 ;; *) broken= ;; esac

command=${1:-} quiet= now= units= active=1
[ $# -eq 0 ] || shift
for arg; do
    case $arg in
        --quiet) quiet=1 ;;
        --now) now=1 ;;
        -*) ;;
        *) units=1; [ -e "$services/$arg" ] || active= ;;
    esac
done
[ -n "$units" ] && [ -z "$broken" ] || active=
[ -n "$active" ] && state=active substate=running || state=inactive substate=dead

case $command in
    is-active)
        [ -n "$quiet" ] || echo "$state"
        [ -n "$active" ] || exit 3 ;;
    show)
        case "$*" in
            *LoadState*) echo loaded ;;
            *SubState*) echo "$substate" ;;
            *) echo "$state" ;;
        esac ;;
    stop) for arg; do case $arg in -*) ;; *) /usr/bin/rm -f -- "$services/$arg" ;; esac; done ;;
    start | restart | enable)
        [ "$command" != enable ] || [ -n "$now" ] || exit 0
        [ -z "$broken" ] || { echo 'Simulated systemd activation failure' >&2; exit 1; }
        for arg; do case $arg in -*) ;; *) : > "$services/$arg" ;; esac; done ;;
esac
"""),
        )

        self.write_dpkg_shim()

        for noop in ("chown", "chmod", "useradd", "usermod", "userdel", "groupdel", "lsb_release"):
            self.write_executable(self.bin_dir / noop, "#!/bin/sh\nexit 0\n")

        self.write_executable(
            self.bin_dir / "apt-mark",
            shell_mock('CALL_LOG=$AF_SYNTH_LOG\nlog_call apt-mark "$@"\n'),
        )

        self.write_executable(
            self.bin_dir / "git",
            "#!/bin/bash\nexit 1\n",
        )

        self.write_executable(
            self.bin_dir / "curl",
            r"""#!/usr/bin/env python3
import sys
args = sys.argv[1:]
joined = " ".join(args)
if "127.0.0.1" in joined or "localhost" in joined:
    if "-w" in args:
        sys.stdout.write("200")
    sys.exit(0)
if "api.github.com/repos/ronggang/transmission-web-control" in joined:
    sys.stdout.write('{"tag_name":"v1.6.1-update1"}\n')
    sys.exit(0)
sys.exit(1)
""",
        )

        self.write_executable(
            self.bin_dir / "id",
            r"""#!/bin/bash
if [[ "${1:-}" == "-u" ]]; then
    echo 0
    exit 0
fi
exit 0
""",
        )

        self.write_executable(
            self.bin_dir / "openssl",
            r"""#!/usr/bin/env python3
import sys
from pathlib import Path
args = sys.argv[1:]
for flag in ("-out", "-keyout"):
    if flag in args:
        idx = args.index(flag)
        if idx + 1 < len(args):
            p = Path(args[idx + 1])
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text("SYNTH-CERT\n")
""",
        )

    def env(self, extra=None):
        env = {
            k: v
            for k, v in os.environ.items()
            if not k.startswith(("AF_", "AETHERFLOW_"))
            and k not in ("LOCK_DIR", "LOGFILE", "TEST_ROOT", "DELETE_DATA")
        }
        env.update(
            {
                "PATH": f"{self.bin_dir}:{self.root / 'usr/sbin'}:{self.root / 'usr/bin'}:/usr/bin:/bin",
                "AF_SYNTH_DPKG_STATE": str(self.state_path),
                "AF_SYNTH_APT_REPO": str(self.repo_path),
                "AF_SYNTH_APT_BEHAVIOR": str(self.behavior_path),
                "AF_SYNTH_LOG": str(self.log_path),
                "AF_TRANSACTION_ROOT": str(self.root / "var/backups/tx-root"),
                "AF_RECOVERY_ROOT": str(self.root / "var/backups/aetherflow-recovery"),
                "AF_JOB_SCRATCH_ROOT": str(self.root / "tmp/scratch"),
                "AF_FIXTURE_ROOT": str(self.root),
                "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
                "AETHERFLOW_FS_ROOT": str(self.root),
                "AETHERFLOW_SKIP_ENV_FILES": "1",
                "TEST_ROOT": str(self.root),
                "LOCK_DIR": str(self.root / "install"),
                "MASTER_USER": "admin",
                "MASTER_PASS": "test-pass-1234",
                "DEBIAN_FRONTEND": "noninteractive",
            }
        )
        if extra:
            env.update(extra)
        return env

    def commands(self):
        if not self.log_path.exists():
            return []
        return [json.loads(line) for line in self.log_path.read_text().splitlines() if line.strip()]

    def dpkg_state(self):
        return json.loads(self.state_path.read_text())

    def run_bash(self, body, extra_env=None):
        script = f"""
set -euo pipefail
source "{self.common_sh}"
require_root() {{ :; }}
wait_for_service_ready() {{ :; }}
{body}
"""
        return subprocess.run(
            ["bash", "-c", script],
            env=self.env(extra_env),
            text=True,
            capture_output=True,
            timeout=120,
        )

    def run_install_script(self, app_name, extra_env=None, prelude=""):
        raw = (INSTALL_DIR / f"installpackage-{app_name}").read_text()
        rebased = self.rebase(raw)
        script_path = self.root / "packages/package/install" / f"installpackage-{app_name}"
        script_path.parent.mkdir(parents=True, exist_ok=True)
        # Inject non-root test stubs right before require_root (after common.sh is sourced)
        inject = f"""
require_root() {{ :; }}
wait_for_service_ready() {{ :; }}
install_apt_signing_key() {{ mkdir -p "$(dirname "$2")"; printf 'synth-key\\n' > "$2"; }}
seed_jellyfin_master_user() {{ :; }}
{prelude}
"""
        if "\nrequire_root\n" in rebased:
            rebased = rebased.replace("\nrequire_root\n", "\n" + inject + "\nrequire_root\n", 1)
        else:
            rebased = inject + "\n" + rebased
        script_path.write_text(rebased)
        script_path.chmod(0o755)
        return subprocess.run(
            ["bash", str(script_path)],
            env=self.env(extra_env),
            text=True,
            capture_output=True,
            timeout=20,
        )


class AptExactVersionTests(unittest.TestCase):
    def test_apt_wrapper_and_rollback_inject_validated_dpkg_lock_timeout(self):
        repo = {"demo-pkg": ["1.0.0-1", "2.0.0-1"]}
        with SyntheticAptEnvironment(repo, installed={"demo-pkg": "1.0.0-1"}) as env:
            script = env.root / "test-lock-timeout.sh"
            script.write_text(
                f"""#!/bin/bash
set -euo pipefail
export LOCK_DIR="{env.root}/install"
export LOGFILE="{env.root}/var/log/aetherflow/test.log"
source "{env.common_sh}"
# 1. Default timeout (120) on passthrough apt-get update & install
unset DPKG_LOCK_TIMEOUT
apt-get update -qq
apt-get install -y demo-pkg

# 2. Custom numeric timeout (45)
DPKG_LOCK_TIMEOUT=45 apt-get install -y demo-pkg

# 3. Non-numeric timeout falls back to 120
DPKG_LOCK_TIMEOUT="abc;rm -rf /" apt-get update

# 4. Explicit caller DPkg::Lock::Timeout is preserved without duplication
DPKG_LOCK_TIMEOUT=45 apt-get -o DPkg::Lock::Timeout=90 update

# 5. rollback_apt_packages injects validated DPkg::Lock::Timeout on remove & downgrade
export AF_TX_DIR="{env.root}/tmp/tx-root/rb-test"
mkdir -p "$AF_TX_DIR/apt-packages"
printf '%s\\n' '1.0.0-1' > "$AF_TX_DIR/apt-packages/demo-pkg"
DPKG_LOCK_TIMEOUT=75 rollback_apt_packages
""",
                encoding="utf-8",
            )
            script.chmod(0o755)
            run_env = os.environ.copy()
            run_env.update(
                {
                    "AF_SYNTH_DPKG_STATE": str(env.state_path),
                    "AF_SYNTH_APT_REPO": str(env.repo_path),
                    "AF_SYNTH_APT_BEHAVIOR": str(env.behavior_path),
                    "AF_SYNTH_LOG": str(env.log_path),
                    "AETHERFLOW_SKIP_ENV_FILES": "1",
                }
            )
            res = subprocess.run(
                ["bash", str(script)],
                env=run_env,
                text=True,
                capture_output=True,
                timeout=30,
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            cmds = [c for c in env.commands() if c and c[0] == "apt-get"]
            self.assertGreaterEqual(len(cmds), 5, f"expected >=5 apt-get calls, got {cmds}")
            # 1a. Default update
            self.assertIn("DPkg::Lock::Timeout=120", cmds[0])
            # 1b. Default install
            self.assertIn("DPkg::Lock::Timeout=120", cmds[1])
            # 2. Custom numeric 45
            self.assertIn("DPkg::Lock::Timeout=45", cmds[2])
            # 3. Non-numeric fallback -> 120
            self.assertIn("DPkg::Lock::Timeout=120", cmds[3])
            self.assertFalse(any("abc" in a for a in cmds[3]))
            # 4. Explicit caller option preserved without duplicate
            timeout_opts = [a for a in cmds[4] if "DPkg::Lock::Timeout=" in a]
            self.assertEqual(timeout_opts, ["DPkg::Lock::Timeout=90"])
            # 5. Rollback downgrade injected 75
            rollback_cmds = [c for c in cmds[5:] if "--allow-downgrades" in c]
            self.assertTrue(rollback_cmds, f"expected rollback downgrade command in {cmds[5:]}")
            self.assertIn("DPkg::Lock::Timeout=75", rollback_cmds[0])


if __name__ == "__main__":
    unittest.main()
