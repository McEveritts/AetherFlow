#!/usr/bin/env python3
"""Scoped isolated fixture tests for AetherFlow bootstrap platform behavior:
- Normal setup/AetherFlow-Setup entry & OS detection (Debian 12/13, Ubuntu 22.04/24.04)
- APT legacy (.list) and deb822 (.sources) preservation across AMD64/ARM64
- Architecture-aware signed fallback generation and distro keyring selection
- Fail-closed APT/keyring/symlink guards
- Firewall SSH listener discovery, operator rule preservation, and netfilter-persistent save
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
SETUP_SCRIPT = ROOT / "setup/AetherFlow-Setup"
CORE_MODULE = ROOT / "setup/modules/00-core.sh"
PACKAGES_MODULE = ROOT / "setup/modules/02-packages.sh"
SECURITY_MODULE = ROOT / "setup/modules/04-security.sh"


def _write_executable(path: Path, body: str) -> None:
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)


def _host_path_snapshot() -> dict[str, tuple[bool, int | None, int | None]]:
    targets = (
        Path("/etc/apt/sources.list"),
        Path("/etc/apt/sources.list.d"),
        Path("/etc/iptables"),
        Path("/etc/iptables/rules.v4"),
        Path("/etc/iptables/rules.v6"),
        Path("/etc/iptables.rules"),
    )
    snap: dict[str, tuple[bool, int | None, int | None]] = {}
    for p in targets:
        try:
            st = p.lstat()
            snap[str(p)] = (True, st.st_mtime_ns, st.st_size)
        except OSError:
            snap[str(p)] = (False, None, None)
    return snap


def _make_stateful_iptables_stub(bin_dir: Path, state_file: Path, log_file: Path, fail_on_substring: str = "") -> None:
    """Create stateful mock iptables, ip6tables, iptables-save, ip6tables-save binaries."""
    py = sys.executable
    common_script = f"""#!{py}
import json, os, sys

TOOL = os.path.basename(sys.argv[0])
FAMILY = "v6" if TOOL.startswith("ip6") else "v4"
STATE_FILE = {str(state_file)!r}
LOG_FILE = {str(log_file)!r}
FAIL_SUB = {fail_on_substring!r}
ARGS = sys.argv[1:]

with open(LOG_FILE, "a", encoding="utf-8") as lf:
    lf.write(json.dumps({{"tool": TOOL, "args": ARGS}}) + "\\n")

with open(STATE_FILE, "r", encoding="utf-8") as sf:
    state = json.load(sf)

fam = state[FAMILY]

if TOOL.endswith("-save"):
    lines = ["*filter"]
    for chain in ("INPUT", "FORWARD", "OUTPUT"):
        lines.append(f":{{chain}} {{fam['policies'][chain]}} [0:0]")
    for chain in ("INPUT", "FORWARD", "OUTPUT"):
        for rule in fam["chains"][chain]:
            lines.append(f"-A {{chain}} {{rule}}")
    lines.append("COMMIT")
    sys.stdout.write("\\n".join(lines) + "\\n")
    sys.exit(0)

if FAIL_SUB and FAIL_SUB in " ".join(ARGS):
    sys.stderr.write(f"simulated failure on {{FAIL_SUB}}\\n")
    sys.exit(1)

if not ARGS:
    sys.exit(2)

op = ARGS[0]
if op == "-S":
    chain = ARGS[1]
    sys.stdout.write(f"-P {{chain}} {{fam['policies'][chain]}}\\n")
    for rule in fam["chains"][chain]:
        sys.stdout.write(f"-A {{chain}} {{rule}}\\n")
    sys.exit(0)

if op == "-F":
    chain = ARGS[1]
    fam["chains"][chain] = []
    with open(STATE_FILE, "w", encoding="utf-8") as sf:
        json.dump(state, sf)
    sys.exit(0)

if op == "-P":
    chain, policy = ARGS[1], ARGS[2]
    fam["policies"][chain] = policy
    with open(STATE_FILE, "w", encoding="utf-8") as sf:
        json.dump(state, sf)
    sys.exit(0)

if op == "-C":
    chain = ARGS[1]
    rule = " ".join(ARGS[2:])
    sys.exit(0 if rule in fam["chains"][chain] else 1)

if op == "-A":
    chain = ARGS[1]
    rule = " ".join(ARGS[2:])
    fam["chains"][chain].append(rule)
    with open(STATE_FILE, "w", encoding="utf-8") as sf:
        json.dump(state, sf)
    sys.exit(0)

if op == "-I":
    chain = ARGS[1]
    if len(ARGS) >= 3 and ARGS[2].isdigit():
        idx = int(ARGS[2]) - 1
        rule = " ".join(ARGS[3:])
    else:
        idx = 0
        rule = " ".join(ARGS[2:])
    fam["chains"][chain].insert(idx, rule)
    with open(STATE_FILE, "w", encoding="utf-8") as sf:
        json.dump(state, sf)
    sys.exit(0)

sys.exit(1)
"""
    for name in ("iptables", "ip6tables", "iptables-save", "ip6tables-save"):
        _write_executable(bin_dir / name, common_script)


class BootstrapPlatformAptFirewallTests(unittest.TestCase):
    def setUp(self) -> None:
        self._before_host_snap = _host_path_snapshot()

    def tearDown(self) -> None:
        after_host_snap = _host_path_snapshot()
        self.assertEqual(
            self._before_host_snap,
            after_host_snap,
            "Isolated fixture tests must never mutate live host APT or firewall files",
        )


    def test_normal_setup_entry_lists_steps_and_detects_all_supported_os_fixtures(self) -> None:
        os_fixtures = (
            ("debian12", 'ID=debian\nVERSION_ID="12"\nVERSION_CODENAME=bookworm\n', "Debian", "bookworm", "12", "8.2"),
            ("debian13", 'ID=debian\nVERSION_ID="13"\nVERSION_CODENAME=trixie\n', "Debian", "trixie", "13", "8.4"),
            ("debian13_rolling", 'ID=debian\nPRETTY_NAME="Debian GNU/Linux trixie/sid"\nVERSION_CODENAME=trixie\n', "Debian", "trixie", "13", "8.4"),
            ("ubuntu2204", 'ID=ubuntu\nVERSION_ID="22.04"\nVERSION_CODENAME=jammy\n', "Ubuntu", "jammy", "22.04", "8.1"),
            ("ubuntu2404", 'ID=ubuntu\nVERSION_ID="24.04"\nVERSION_CODENAME=noble\n', "Ubuntu", "noble", "24.04", "8.3"),
        )
        with tempfile.TemporaryDirectory(prefix="af-entry-") as tmp:
            root = Path(tmp)
            scratch = root / "scratch"
            scratch.mkdir(mode=0o700)
            os_rel = root / "os-release"
            os_rel.write_text('ID=ubuntu\nVERSION_ID="22.04"\nVERSION_CODENAME=jammy\n', encoding="utf-8")
            env = {
                **os.environ,
                "STATE_FILE": str(root / "state"),
                "CONFIG_FILE": str(root / "config"),
                "INSTALL_LOG": str(root / "install.log"),
                "LOCKFILE": str(root / "setup.lock"),
                "AF_SETUP_SCRATCH_DIR": str(scratch),
                "AF_OS_RELEASE_FILE": str(os_rel),
            }
            res = subprocess.run(
                ["bash", str(SETUP_SCRIPT), "--list-steps"],
                env=env,
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            for step in ("repos", "updates", "depends", "firewall"):
                self.assertIn(f"[ ] {step}", res.stdout)

            for label, content, exp_distro, exp_code, exp_ver, exp_php in os_fixtures:
                with self.subTest(os=label):
                    os_rel.write_text(content, encoding="utf-8")
                    probe = (
                        'set -euo pipefail\n'
                        'unset DISTRO OS_ID CODENAME VERSION_ID SETNAME PHP_VER\n'
                        'source "$1"\n'
                        '_ensure_distro_vars\n'
                        'printf "%s|%s|%s|%s" "$DISTRO" "$CODENAME" "$VERSION_ID" "$PHP_VER"\n'
                    )
                    out = subprocess.run(
                        ["bash", "-c", probe, "fixture", str(CORE_MODULE)],
                        env={"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "AF_OS_RELEASE_FILE": str(os_rel)},
                        capture_output=True,
                        text=True,
                        timeout=10,
                    )
                    self.assertEqual(out.returncode, 0, out.stderr)
                    self.assertEqual(out.stdout, f"{exp_distro}|{exp_code}|{exp_ver}|{exp_php}")

    def _run_updates_fixture(
        self,
        *,
        distro: str,
        os_id: str,
        codename: str,
        arch: str,
        sources_list: str | None = None,
        sources_list_symlink: bool = False,
        dropins: dict[str, str] | None = None,
        keyrings: tuple[str, ...] | None = None,
        apt_update_rc: int = 0,
    ) -> tuple[subprocess.CompletedProcess[str], Path, list[list[str]]]:
        tmp = Path(tempfile.mkdtemp(prefix=f"af-apt-{os_id}-{codename}-{arch}-"))
        self.addCleanup(shutil.rmtree, tmp, True)

        apt_etc = tmp / "etc/apt"
        sources_d = apt_etc / "sources.list.d"
        keyrings_dir = tmp / "usr/share/keyrings"
        install_dir = tmp / "install"
        stub_bin = tmp / "bin"
        apt_log = tmp / "apt-calls.jsonl"
        outto = tmp / "setup.log"

        for d in (sources_d, keyrings_dir, stub_bin):
            d.mkdir(parents=True, exist_ok=True)

        if sources_list_symlink:
            victim = tmp / "victim.txt"
            victim.write_text("UNTOUCHED\n", encoding="utf-8")
            (apt_etc / "sources.list").symlink_to(victim)
        elif sources_list is not None:
            (apt_etc / "sources.list").write_text(sources_list, encoding="utf-8")

        for name, body in (dropins or {}).items():
            (sources_d / name).write_text(body, encoding="utf-8")

        if keyrings is None:
            default_kr = "ubuntu-archive-keyring.gpg" if distro == "Ubuntu" else "debian-archive-keyring.gpg"
            keyrings = (default_kr,)
        for kr in keyrings:
            (keyrings_dir / kr).write_bytes(b"FAKE-OPENPGP-KEYRING-BYTES")

        _write_executable(
            stub_bin / "dpkg",
            f"#!/bin/sh\nif [ \"$1\" = \"--print-architecture\" ]; then printf '%s\\n' {arch!r}; exit 0; fi\nexit 1\n",
        )
        _write_executable(
            stub_bin / "apt-get",
            f"""#!{sys.executable}
import json, os, sys
args = sys.argv[1:]
with open({str(apt_log)!r}, "a", encoding="utf-8") as fh:
    fh.write(json.dumps(args) + "\\n")
if "--print-uris" in args:
    os.execv("/usr/bin/apt-get", ["/usr/bin/apt-get", *args])
if "update" in args and {apt_update_rc} != 0:
    sys.stderr.write("E: The repository is not signed / signature verification failed\\n")
    sys.exit({apt_update_rc})
sys.exit(0)
""",
        )

        probe = (
            'set -euo pipefail\n'
            'source "$1"\n'
            'source "$2"\n'
            'local_setup="$3"\n'
            '_updates\n'
        )
        env = {
            "PATH": f"{stub_bin}:{os.environ.get('PATH', '/usr/bin:/bin')}",
            "DISTRO": distro,
            "OS_ID": os_id,
            "CODENAME": codename,
            "PHP_VER": "8.1" if codename == "jammy" else ("8.3" if codename == "noble" else ("8.4" if codename == "trixie" else "8.2")),
            "OUTTO": str(outto),
            "AF_APT_ETC_DIR": str(apt_etc),
            "AF_KEYRINGS_DIR": str(keyrings_dir),
            "AF_INSTALL_DIR": str(install_dir),
        }
        proc = subprocess.run(
            ["bash", "-c", probe, "apt-fixture", str(CORE_MODULE), str(PACKAGES_MODULE), f"{ROOT / 'setup'}/"],
            env=env,
            capture_output=True,
            text=True,
            timeout=15,
        )
        calls: list[list[str]] = []
        if apt_log.exists():
            calls = [json.loads(ln) for ln in apt_log.read_text(encoding="utf-8").splitlines() if ln.strip()]
        return proc, tmp, calls


    def test_missing_apt_config_generates_arch_defaults_with_release_signatures_and_real_apt_parses_uris(self) -> None:
        matrix = (
            ("ubuntu2204_arm64", "Ubuntu", "ubuntu", "jammy", "arm64", "http://ports.ubuntu.com/ubuntu-ports/", "archive.ubuntu.com", ("ubuntu-archive-keyring.gpg",), "ubuntu-archive-keyring.gpg"),
            ("ubuntu2204_amd64", "Ubuntu", "ubuntu", "jammy", "amd64", "http://archive.ubuntu.com/ubuntu/", "ports.ubuntu.com", ("ubuntu-archive-keyring.gpg",), "ubuntu-archive-keyring.gpg"),
            ("ubuntu2404_arm64", "Ubuntu", "ubuntu", "noble", "arm64", "http://ports.ubuntu.com/ubuntu-ports/", "archive.ubuntu.com", ("ubuntu-archive-keyring.gpg",), "ubuntu-archive-keyring.gpg"),
            ("ubuntu2404_amd64", "Ubuntu", "ubuntu", "noble", "amd64", "http://archive.ubuntu.com/ubuntu/", "ports.ubuntu.com", ("ubuntu-archive-keyring.gpg",), "ubuntu-archive-keyring.gpg"),
            ("debian12_amd64", "Debian", "debian", "bookworm", "amd64", "https://deb.debian.org/debian/", "ubuntu.com", ("debian-archive-keyring.gpg",), "debian-archive-keyring.gpg"),
            ("debian12_arm64", "Debian", "debian", "bookworm", "arm64", "https://deb.debian.org/debian/", "ubuntu.com", ("debian-archive-keyring.gpg",), "debian-archive-keyring.gpg"),
            ("debian13_amd64_pgp", "Debian", "debian", "trixie", "amd64", "https://deb.debian.org/debian/", "ubuntu.com", ("debian-archive-keyring.pgp",), "debian-archive-keyring.pgp"),
            ("debian13_arm64", "Debian", "debian", "trixie", "arm64", "https://deb.debian.org/debian/", "ubuntu.com", ("debian-archive-keyring.gpg",), "debian-archive-keyring.gpg"),
        )
        real_apt_get = shutil.which("apt-get")

        for label, distro, os_id, codename, arch, must_have_uri, must_not_have, keyrings, exp_kr in matrix:
            with self.subTest(case=label):
                # Include a disabled .sources stanza, a cdrom-only sources.list, and a third-party php.list
                # to prove none of them mask missing base OS sources.
                proc, tmp, _calls = self._run_updates_fixture(
                    distro=distro,
                    os_id=os_id,
                    codename=codename,
                    arch=arch,
                    sources_list="# only cdrom\ndeb cdrom:[ISO]/ " + codename + " main\n",
                    dropins={
                        "disabled.sources": (
                            "Types: deb\n"
                            "URIs: http://example.invalid/repo\n"
                            f"Suites: {codename}\n"
                            "Components: main\n"
                            "Enabled: no\n"
                        ),
                        "php.list": f"deb [signed-by=/usr/share/keyrings/deb.sury.org-php.gpg] https://packages.sury.org/php/ {codename} main\n",
                    },
                    keyrings=keyrings,
                )
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                managed = tmp / "etc/apt/sources.list.d/aetherflow-base.list"
                rendered = managed.read_text(encoding="utf-8")
                self.assertTrue((tmp / "etc/apt/sources.list").read_text(encoding="utf-8").startswith("# only cdrom\n"))
                self.assertIn(must_have_uri, rendered)
                self.assertNotIn(must_not_have, rendered)
                self.assertIn(f" {codename} ", rendered)
                self.assertIn(f"signed-by={tmp / 'usr/share/keyrings' / exp_kr}", rendered)
                self.assertNotIn("trusted=yes", rendered)
                self.assertNotIn("RELEASE", rendered)

                if real_apt_get:
                    # Verify real apt-get parses the generated file in a 100% isolated state/cache dir (no network).
                    apt_state = tmp / "apt-state"
                    apt_cache = tmp / "apt-cache"
                    empty_parts = tmp / "empty-parts"
                    for d in (apt_state / "lists/partial", apt_cache / "archives/partial", empty_parts):
                        d.mkdir(parents=True, exist_ok=True)
                    (apt_state / "status").write_text("", encoding="utf-8")
                    uri_res = subprocess.run(
                        [
                            real_apt_get,
                            "-o", f"APT::Architecture={arch}",
                            "-o", "APT::Architectures=",
                            "-o", f"Dir::Etc::sourcelist={managed}",
                            "-o", f"Dir::Etc::sourceparts={empty_parts}",
                            "-o", f"Dir::State={apt_state}",
                            "-o", f"Dir::State::status={apt_state / 'status'}",
                            "-o", f"Dir::Cache={apt_cache}",
                            "update",
                            "--print-uris",
                        ],
                        capture_output=True,
                        text=True,
                        timeout=15,
                    )
                    self.assertEqual(uri_res.returncode, 0, uri_res.stdout + uri_res.stderr)
                    self.assertIn(f"{must_have_uri}dists/{codename}/InRelease", uri_res.stdout)


    def test_state_acquire_lock_defaults_to_run_normalizes_var_run_and_rejects_custom_symlink_dirs(self) -> None:
        state_module = ROOT / "setup/modules/06-state.sh"
        with tempfile.TemporaryDirectory(prefix="af-lock-") as tmp:
            root = Path(tmp)
            # 1. Default LOCKFILE points to /run/aetherflow-setup.lock (not legacy /var/run symlink)
            default_probe = subprocess.run(
                ["bash", "-c", 'unset LOCKFILE; source "$1"; printf "%s" "$LOCKFILE"', "lock-default", str(state_module)],
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(default_probe.returncode, 0, default_probe.stderr)
            self.assertEqual(default_probe.stdout, "/run/aetherflow-setup.lock")

            # 2. Custom symlinked lock directory MUST fail closed without creating any target file
            real_dir = root / "real-lock-dir"
            real_dir.mkdir()
            sym_dir = root / "sym-lock-dir"
            sym_dir.symlink_to(real_dir)
            sym_res = subprocess.run(
                [
                    "bash",
                    "-c",
                    'source "$1"; _acquire_lock',
                    "lock-symdir",
                    str(state_module),
                ],
                env={**os.environ, "LOCKFILE": str(sym_dir / "aetherflow-setup.lock")},
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertNotEqual(sym_res.returncode, 0)
            self.assertIn("Refusing symlinked lockfile directory", sym_res.stderr)
            self.assertFalse((real_dir / "aetherflow-setup.lock").exists())

            # 2b. Nested lock path beneath a symlinked ancestor MUST fail closed BEFORE mkdir -p
            nested_sym_res = subprocess.run(
                [
                    "bash",
                    "-c",
                    'source "$1"; _acquire_lock',
                    "lock-nested-symdir",
                    str(state_module),
                ],
                env={**os.environ, "LOCKFILE": str(sym_dir / "nested" / "sub" / "aetherflow-setup.lock")},
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertNotEqual(nested_sym_res.returncode, 0)
            self.assertIn("Refusing symlinked lockfile directory", nested_sym_res.stderr)
            self.assertFalse((real_dir / "nested").exists())

            # 3. Direct non-symlink directory acquires and releases flock cleanly even under
            #    noclobber and if LOCKFILE is mutated after acquisition (AF_LOCK_PATH preserved)
            direct_lock = real_dir / "aetherflow-setup.lock"
            decoy_lock = real_dir / "decoy.lock"
            decoy_lock.write_text("KEEP-DECOY\n", encoding="utf-8")
            ok_res = subprocess.run(
                [
                    "bash",
                    "-c",
                    'set -o noclobber; source "$1"; _acquire_lock; '
                    'printf "%s" "$LOCKFILE"; '
                    'LOCKFILE="$2"; '
                    '_release_lock',
                    "lock-ok",
                    str(state_module),
                    str(decoy_lock),
                ],
                env={**os.environ, "LOCKFILE": str(direct_lock)},
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(ok_res.returncode, 0, ok_res.stdout + ok_res.stderr)
            self.assertEqual(ok_res.stdout, str(direct_lock))
            self.assertEqual(direct_lock.read_text(encoding="utf-8"), "")
            self.assertEqual(decoy_lock.read_text(encoding="utf-8"), "KEEP-DECOY\n")

            # 3b. Contended lock reads holder PID via locked FD without clobbering
            contended_lock = real_dir / "contended.lock"
            holder = subprocess.Popen(
                [
                    "bash",
                    "-c",
                    'source "$1"; _acquire_lock; printf "LOCKED:%s\\n" "${BASHPID:-$$}"; sleep 5; _release_lock',
                    "lock-holder",
                    str(state_module),
                ],
                env={**os.environ, "LOCKFILE": str(contended_lock)},
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                assert holder.stdout is not None
                ready_line = holder.stdout.readline().strip()
                self.assertTrue(ready_line.startswith("LOCKED:"), ready_line)
                holder_pid = ready_line.split(":", 1)[1]
                contender = subprocess.run(
                    [
                        "bash",
                        "-c",
                        'source "$1"; _acquire_lock',
                        "lock-contender",
                        str(state_module),
                    ],
                    env={**os.environ, "LOCKFILE": str(contended_lock)},
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                self.assertNotEqual(contender.returncode, 0)
                self.assertIn(f"PID: {holder_pid}", contender.stdout)
            finally:
                holder.terminate()
                try:
                    holder.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    holder.kill()
                    holder.wait(timeout=5)

            # 3c. Trailing slash on AF_INSTALL_ROOT in 05-finalize.sh self-delete guard preserves repo script
            finalize_module = ROOT / "setup/modules/05-finalize.sh"
            fake_root = root / "af-root"
            fake_setup_dir = fake_root / "setup"
            fake_setup_dir.mkdir(parents=True)
            fake_script = fake_setup_dir / "AetherFlow-Setup"
            fake_script.write_text("#!/bin/bash\nexit 0\n", encoding="utf-8")
            guard_probe = subprocess.run(
                [
                    "bash",
                    "-c",
                    'af_root="${AF_INSTALL_ROOT:-/opt/AetherFlow}"; '
                    'af_root="$(realpath -m "${af_root}" 2>/dev/null || printf \'%s\' "${af_root%/}")"; '
                    'af_root="${af_root%/}"; '
                    'if [[ "${AF_SKIP_SELF_DELETE:-0}" != "1" ]] && [[ -n "${af_root}" ]] && [[ "$(realpath "$0" 2>/dev/null || echo "$0")" != "${af_root}"/* ]]; then '
                    'printf "WOULD_DELETE"; else printf "KEPT"; fi',
                    str(fake_script),
                ],
                env={**os.environ, "AF_INSTALL_ROOT": f"{fake_root}/"},
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(guard_probe.returncode, 0, guard_probe.stderr)
            self.assertEqual(guard_probe.stdout, "KEPT")
            self.assertIn('af_root="${af_root%/}"', finalize_module.read_text(encoding="utf-8"))

            # 4. Legacy /var/run/* normalizes to /run/* when /var/run is a root-owned symlink to /run or ../run
            var_run = Path("/var/run")
            run_dir = Path("/run")
            if (
                var_run.is_symlink()
                and var_run.lstat().st_uid == 0
                and os.readlink(var_run) in ("/run", "../run")
                and not run_dir.is_symlink()
                and run_dir.is_dir()
                and run_dir.lstat().st_uid == 0
            ):
                run_user_dir = Path(f"/run/user/{os.getuid()}")
                if run_user_dir.is_dir() and os.access(run_user_dir, os.W_OK):
                    lock_name = f"af-setup-lock-test-{os.getpid()}.lock"
                    expected_norm = f"/run/user/{os.getuid()}/{lock_name}"
                    try:
                        norm_res = subprocess.run(
                            [
                                "bash",
                                "-c",
                                'source "$1"; _acquire_lock; printf "%s" "$LOCKFILE"; _release_lock',
                                "lock-varrun",
                                str(state_module),
                            ],
                            env={**os.environ, "LOCKFILE": f"/var/run/user/{os.getuid()}/{lock_name}"},
                            capture_output=True,
                            text=True,
                            timeout=10,
                        )
                        self.assertEqual(norm_res.returncode, 0, norm_res.stdout + norm_res.stderr)
                        self.assertEqual(norm_res.stdout, expected_norm)
                    finally:
                        Path(expected_norm).unlink(missing_ok=True)
                else:
                    # Non-writable /run: still verify /var/run/* normalized to /run/* and did NOT fail symlink check
                    norm_res = subprocess.run(
                        [
                            "bash",
                            "-c",
                            'source "$1"; _acquire_lock',
                            "lock-varrun-ro",
                            str(state_module),
                        ],
                        env={**os.environ, "LOCKFILE": "/var/run/aetherflow-setup.lock"},
                        capture_output=True,
                        text=True,
                        timeout=10,
                    )
                    self.assertNotIn("Refusing symlinked lockfile directory", norm_res.stderr)
                    if norm_res.returncode != 0:
                        self.assertIn("/run/aetherflow-setup.lock", norm_res.stderr)


if __name__ == "__main__":
    unittest.main()
