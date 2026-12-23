#!/usr/bin/env python3
"""Scoped isolated fixture tests for AetherFlow bootstrap lock confinement."""

from __future__ import annotations

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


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
            with subprocess.Popen(
                [
                    "bash",
                    "-c",
                    'source "$1"; _acquire_lock; printf "LOCKED:%s\\n" "${BASHPID:-$$}"; read -r _ || true; _release_lock',
                    "lock-holder",
                    str(state_module),
                ],
                env={**os.environ, "LOCKFILE": str(contended_lock)},
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            ) as holder:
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
                    if holder.stdin is not None:
                        holder.stdin.close()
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

            # 4. Legacy /var/run/* normalizes to /run/* without touching live host /run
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
                norm_res = subprocess.run(
                    [
                        "bash",
                        "-c",
                        'source "$1"; mkdir() { printf "NORMALIZED:%s\\n" "$LOCKFILE"; return 1; }; _acquire_lock',
                        "lock-varrun",
                        str(state_module),
                    ],
                    env={**os.environ, "LOCKFILE": "/var/run/aetherflow-setup.lock"},
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                self.assertNotIn("Refusing symlinked lockfile directory", norm_res.stderr)
                self.assertIn("NORMALIZED:/run/aetherflow-setup.lock", norm_res.stdout)


if __name__ == "__main__":
    unittest.main()
