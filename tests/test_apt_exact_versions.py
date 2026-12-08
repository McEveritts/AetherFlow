"""Synthetic regression tests for exact APT version pinning, receipts, and rollback."""

import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from tests.installer_test_helpers import ROOT, read_common_sh_source, replace_paths_once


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
            "etc/apt/sources.list.d",
            "etc/apt/keyrings",
            "etc/default",
            "etc/deluge",
            "etc/jellyfin",
            "etc/netdata",
            "etc/novnc",
            "etc/systemd/system",
            "etc/transmission-daemon",
            "etc/wireguard",
            "opt/emby-server",
            "var/lib/aetherflow/apt-reinstall-required",
            "var/lib/deluge",
            "var/lib/grafana",
            "var/lib/jellyfin",
            "var/lib/kasmvnc",
            "var/lib/quassel",
            "var/lib/transmission",
            "var/lib/transmission-daemon",
            "var/log/aetherflow",
            "var/log/deluge",
            "var/log/quassel",
            "usr/bin",
            "usr/sbin",
            "usr/lib/jellyfin",
            "usr/lib/python3/dist-packages/deluge",
            "usr/lib/quassel",
            "usr/lib/transmission",
            "usr/share/deluge",
            "usr/share/jellyfin",
            "usr/share/quassel",
            "usr/share/transmission/web",
            "tmp/tx-root",
            "tmp/scratch",
        ):
            (self.root / rel).mkdir(parents=True, exist_ok=True)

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
            'export PATH="/usr/local/nodejs/bin:',
            f'export PATH="{self.bin_dir}:{self.root / "usr/sbin"}:{self.root / "usr/bin"}:/usr/local/nodejs/bin:',
            1,
        )
        self.common_sh.write_text(common_text)

        self._install_shims()

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        self._tmp.cleanup()

    def rebase(self, text):
        root_str = str(self.root)
        replacements = {
            "/var/lib/aetherflow/apt-reinstall-required": f"{root_str}/var/lib/aetherflow/apt-reinstall-required",
            "/var/lib/aetherflow": f"{root_str}/var/lib/aetherflow",
            "/var/log/aetherflow": f"{root_str}/var/log/aetherflow",
            "/var/lib/deluge": f"{root_str}/var/lib/deluge",
            "/var/log/deluge": f"{root_str}/var/log/deluge",
            "/var/lib/quassel": f"{root_str}/var/lib/quassel",
            "/var/log/quassel": f"{root_str}/var/log/quassel",
            "/var/lib/jellyfin": f"{root_str}/var/lib/jellyfin",
            "/var/lib/grafana": f"{root_str}/var/lib/grafana",
            "/var/lib/kasmvnc": f"{root_str}/var/lib/kasmvnc",
            "/var/lib/transmission-daemon": f"{root_str}/var/lib/transmission-daemon",
            "/var/lib/transmission": f"{root_str}/var/lib/transmission",
            "/var/lib/netdata": f"{root_str}/var/lib/netdata",
            "/etc/deluge": f"{root_str}/etc/deluge",
            "/etc/netdata": f"{root_str}/etc/netdata",
            "/etc/jellyfin": f"{root_str}/etc/jellyfin",
            "/etc/default/quasselcore": f"{root_str}/etc/default/quasselcore",
            "/etc/transmission-daemon": f"{root_str}/etc/transmission-daemon",
            "/etc/wireguard": f"{root_str}/etc/wireguard",
            "/etc/novnc": f"{root_str}/etc/novnc",
            "/etc/apt/sources.list.d": f"{root_str}/etc/apt/sources.list.d",
            "/etc/apt/keyrings": f"{root_str}/etc/apt/keyrings",
            "/etc/aetherflow": f"{root_str}/etc/aetherflow",
            "/etc/systemd/system": f"{root_str}/etc/systemd/system",
            "/opt/emby-server": f"{root_str}/opt/emby-server",
            "/opt/netdata": f"{root_str}/opt/netdata",
            "/usr/bin/deluged": f"{root_str}/usr/bin/deluged",
            "/usr/bin/deluge-web": f"{root_str}/usr/bin/deluge-web",
            "/usr/bin/deluge-console": f"{root_str}/usr/bin/deluge-console",
            "/usr/lib/python3/dist-packages/deluge": f"{root_str}/usr/lib/python3/dist-packages/deluge",
            "/usr/share/deluge": f"{root_str}/usr/share/deluge",
            "/usr/bin/quasselcore": f"{root_str}/usr/bin/quasselcore",
            "/usr/lib/quassel": f"{root_str}/usr/lib/quassel",
            "/usr/share/quassel": f"{root_str}/usr/share/quassel",
            "/usr/bin/jellyfin": f"{root_str}/usr/bin/jellyfin",
            "/usr/lib/jellyfin": f"{root_str}/usr/lib/jellyfin",
            "/usr/share/jellyfin": f"{root_str}/usr/share/jellyfin",
            "/usr/bin/transmission-daemon": f"{root_str}/usr/bin/transmission-daemon",
            "/usr/bin/transmission-remote": f"{root_str}/usr/bin/transmission-remote",
            "/usr/share/transmission/web": f"{root_str}/usr/share/transmission/web",
            "/usr/share/transmission": f"{root_str}/usr/share/transmission",
            "/usr/lib/transmission": f"{root_str}/usr/lib/transmission",
            "/usr/sbin/netdata": f"{root_str}/usr/sbin/netdata",
            "/usr/local/sbin/netdata": f"{root_str}/usr/local/sbin/netdata",
            "/usr/lib/netdata": f"{root_str}/usr/lib/netdata",
            "/usr/libexec/netdata": f"{root_str}/usr/libexec/netdata",
            "/usr/share/netdata": f"{root_str}/usr/share/netdata",
            "/install": f"{root_str}/install",
        }
        return replace_paths_once(text, replacements)

    def write_executable(self, path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body)
        path.chmod(0o755)
        return path

    def _install_shims(self):
        self.write_executable(
            self.bin_dir / "dpkg-query",
            r"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

state = json.loads(Path(os.environ["AF_SYNTH_DPKG_STATE"]).read_text())
fmt = ""
pkg = None
args = sys.argv[1:]
i = 0
while i < len(args):
    a = args[i]
    if a.startswith("-f="):
        fmt = a[3:]
    elif a in ("-f", "--showformat") and i + 1 < len(args):
        fmt = args[i + 1]
        i += 1
    elif not a.startswith("-"):
        pkg = a
    i += 1

if not pkg or pkg not in state:
    sys.stderr.write(f"dpkg-query: no packages found matching {pkg}\n")
    sys.exit(1)

entry = state[pkg]
status = entry.get("status", "installed")
version = entry.get("version", "")
out = fmt.replace("${db:Status-Status}", status).replace("${Version}", version).replace("\\n", "\n")
sys.stdout.write(out)
""",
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

if subcmd == "remove":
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

        self.write_executable(
            self.bin_dir / "systemctl",
            r"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

log_path = Path(os.environ["AF_SYNTH_LOG"])
with log_path.open("a") as fh:
    fh.write(json.dumps(["systemctl", *sys.argv[1:]]) + "\n")

svc_path = Path(os.environ["AF_SYNTH_DPKG_STATE"]).with_name("svc-state.json")
svc = json.loads(svc_path.read_text()) if svc_path.exists() else {}
args = sys.argv[1:]
behavior = json.loads(Path(os.environ["AF_SYNTH_APT_BEHAVIOR"]).read_text())

cmd = args[0] if args else ""
units = [a for a in args[1:] if not a.startswith("-") and a != "--"]

if cmd == "is-active":
    active = bool(units) and all(svc.get(u, False) for u in units) and not behavior.get("fail_service")
    if "--quiet" not in args:
        print("active" if active else "inactive")
    sys.exit(0 if active else 3)

if cmd == "show":
    active = bool(units) and all(svc.get(u, False) for u in units) and not behavior.get("fail_service")
    joined = " ".join(args)
    if "LoadState" in joined:
        print("loaded")
    elif "SubState" in joined:
        print("running" if active else "dead")
    else:
        print("active" if active else "inactive")
    sys.exit(0)

if cmd == "stop":
    for u in units:
        svc[u] = False
    svc_path.write_text(json.dumps(svc))
    sys.exit(0)

if cmd in ("restart", "start") or (cmd == "enable" and "--now" in args):
    if behavior.get("fail_service"):
        sys.stderr.write("Simulated systemd activation failure\n")
        sys.exit(1)
    for u in units:
        svc[u] = True
    svc_path.write_text(json.dumps(svc))
    sys.exit(0)

sys.exit(0)
""",
        )

        self.write_executable(
            self.bin_dir / "dpkg",
            r"""#!/usr/bin/env python3
import os, subprocess, sys
if len(sys.argv) >= 2 and sys.argv[1] == "--print-architecture":
    print("amd64")
    sys.exit(0)
if os.path.exists("/usr/bin/dpkg"):
    sys.exit(subprocess.run(["/usr/bin/dpkg", *sys.argv[1:]]).returncode)
sys.exit(0)
""",
        )

        for noop in ("chown", "chmod", "useradd", "lsb_release"):
            self.write_executable(self.bin_dir / noop, "#!/bin/bash\nexit 0\n")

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
            **os.environ,
            "PATH": f"{self.bin_dir}:{self.root / 'usr/sbin'}:{self.root / 'usr/bin'}:/usr/bin:/bin",
            "AF_SYNTH_DPKG_STATE": str(self.state_path),
            "AF_SYNTH_APT_REPO": str(self.repo_path),
            "AF_SYNTH_APT_BEHAVIOR": str(self.behavior_path),
            "AF_SYNTH_LOG": str(self.log_path),
            "AF_TRANSACTION_ROOT": str(self.root / "tmp/tx-root"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "tmp/scratch"),
            "MASTER_USER": "admin",
            "MASTER_PASS": "test-pass-1234",
            "DEBIAN_FRONTEND": "noninteractive",
        }
        env.pop("AF_TARGET_VERSION", None)
        env.pop("AF_ALLOW_DOWNGRADE", None)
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
            timeout=20,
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


    def test_wireguard_pins_wireguard_tools_and_leaves_wireguard_metapackage_unpinned(self):
        repo = {
            "wireguard-tools": ["1.0.20210914-1.1+b1", "1.0.20210914-2"],
            "wireguard": ["1.0.20210914-1"],
            "qrencode": ["4.1.1-1"],
        }
        with SyntheticAptEnvironment(repo) as env:
            res = env.run_bash(
                f"""
                PACKAGE_NAME="wireguard"
                begin_state_transaction "wg-quick@wg0" 0 "/" "{env.root}/etc/wireguard"
                prepare_apt_package_transaction "{env.root}/etc/wireguard/.af-version" wireguard-tools wireguard
                apt-get install --no-remove -y -qq wireguard wireguard-tools qrencode
                WG_VER="$(resolve_installed_apt_package_version wireguard-tools "1.0.20210914")"
                systemctl start wg-quick@wg0
                queue_app_version "{env.root}/etc/wireguard/.af-version" "$WG_VER"
                commit_app_versions
                INSTALL_COMMITTED=true
                """,
                extra_env={"AF_TARGET_VERSION": "1.0.20210914-1.1+b1"},
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            install_cmd = [c for c in env.commands() if c[:2] == ["apt-get", "install"]][-1]
            self.assertIn("wireguard-tools=1.0.20210914-1.1+b1", install_cmd)
            self.assertIn("wireguard", install_cmd)
            self.assertFalse(any(a.startswith("wireguard=") for a in install_cmd))
            self.assertEqual(
                (env.root / "etc/wireguard/.af-version").read_text().strip(),
                "1.0.20210914-1.1+b1",
            )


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
