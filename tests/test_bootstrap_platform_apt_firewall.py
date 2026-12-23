#!/usr/bin/env python3
"""Isolated fixture tests for the AetherFlow setup modules: OS support, PHP selection, and locking."""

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

    def run_setup_modules(self, script: str, os_release: str | None = None) -> subprocess.CompletedProcess[str]:
        """Source the core and package modules with host commands stubbed, then run *script*."""
        with tempfile.TemporaryDirectory(prefix="af-setup-modules-") as tmp:
            root = Path(tmp)
            env = {"PATH": os.environ["PATH"], "TEST_ROOT": tmp, "AF_APT_ETC_DIR": f"{tmp}/apt", "OUTTO": f"{tmp}/log"}
            if os_release is not None:
                (root / "os-release").write_text(os_release, encoding="utf-8")
                env["AF_OS_RELEASE_FILE"] = str(root / "os-release")
            stubs = "\n".join((
                "lsb_release() { :; }",
                '_save_config() { printf "%s=%s\\n" "$1" "$2"; }',
                "_af_ensure_apt_sources() { :; }",
                'apt-get() { printf "apt-get %s\\n" "$*"; }',
                'apt-add-repository() { printf "add-repository %s\\n" "$*"; }',
                '_af_apt_install() { printf "install %s\\n" "$*"; }',
            ))
            return subprocess.run(
                [
                    "bash", "-c",
                    f'set -u; source "$1"; source "$2"; repo_title= normal= title= message_title= green= alert=\n{stubs}\n{script}',
                    "setup-modules", str(ROOT / "setup/modules/00-core.sh"), str(ROOT / "setup/modules/02-packages.sh"),
                ],
                env=env, capture_output=True, text=True, timeout=20,
            )

    def test_intro_accepts_supported_releases_and_selects_their_php(self) -> None:
        cases = {
            "trixie": ('ID=debian\nVERSION_ID="13"\nVERSION_CODENAME=trixie\n', "13", "8.4"),
            "trixie without a version": ('ID=debian\nVERSION_CODENAME=trixie\n', "13", "8.4"),
            "forky without a version": ('ID=debian\nPRETTY_NAME="Debian GNU/Linux forky/sid"\nVERSION_CODENAME=forky\n', "14", "8.6"),
            "forky by name only": ('ID=debian\nPRETTY_NAME="Debian GNU/Linux forky/sid"\n', "14", "8.6"),
            "noble": ('ID=ubuntu\nVERSION_ID="24.04"\nVERSION_CODENAME=noble\n', "24.04", "8.3"),
            "plucky": ('ID=ubuntu\nVERSION_ID="25.04"\nVERSION_CODENAME=plucky\n', "25.04", "8.4"),
            "resolute": ('ID=ubuntu\nVERSION_ID="26.04"\nVERSION_CODENAME=resolute\n', "26.04", "8.5"),
            "kali": ('ID=kali\nVERSION_ID="2026.4"\nVERSION_CODENAME=kali-rolling\n', "2026.4", "8.4"),
            "kali without a version": ('ID=kali\nVERSION_CODENAME=kali-rolling\n', "13", "8.4"),
        }
        for label, (os_release, version, php) in cases.items():
            with self.subTest(release=label):
                intro = self.run_setup_modules("_intro", os_release)
                self.assertEqual(intro.returncode, 0, intro.stdout + intro.stderr)
                saved = dict(line.split("=", 1) for line in intro.stdout.splitlines() if "=" in line)
                self.assertEqual((saved["VERSION_ID"], saved["PHP_VER"]), (version, php))
                self.assertIn(saved["CODENAME"], (label.split()[0], "kali-rolling"))

                # A resumed run rebuilds the same values without going through _intro again.
                resumed = self.run_setup_modules(
                    'unset VERSION_ID; _ensure_distro_vars; echo "$DISTRO|$CODENAME|$PHP_VER"', os_release,
                )
                self.assertEqual(resumed.returncode, 0, resumed.stderr)
                self.assertEqual(resumed.stdout.strip(), f"{saved['DISTRO']}|{saved['CODENAME']}|{php}")

    def test_intro_rejects_unsupported_releases(self) -> None:
        debian, ubuntu = "AetherFlow requires Debian 13 or newer.", "AetherFlow requires Ubuntu 24.04 or newer."
        cases = {
            "buster": ('ID=debian\nVERSION_ID="10"\nVERSION_CODENAME=buster\n', debian),
            "bullseye": ('ID=debian\nVERSION_ID="11"\nVERSION_CODENAME=bullseye\n', debian),
            "bookworm": ('ID=debian\nVERSION_ID="12"\nVERSION_CODENAME=bookworm\n', debian),
            "bookworm without a version": ('ID=debian\nVERSION_CODENAME=bookworm\n', debian),
            "bionic": ('ID=ubuntu\nVERSION_ID="18.04"\nVERSION_CODENAME=bionic\n', ubuntu),
            "focal": ('ID=ubuntu\nVERSION_ID="20.04"\nVERSION_CODENAME=focal\n', ubuntu),
            "jammy": ('ID=ubuntu\nVERSION_ID="22.04"\nVERSION_CODENAME=jammy\n', ubuntu),
            "fedora": ('ID=fedora\nVERSION_ID="43"\n', "not supported by AetherFlow"),
        }
        for label, (os_release, message) in cases.items():
            with self.subTest(release=label):
                result = self.run_setup_modules("DISTRO=; _intro; echo CONTINUED", os_release)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn(message, result.stdout)
                self.assertNotIn("CONTINUED", result.stdout)
                self.assertNotIn("PHP_VER=", result.stdout)

    def test_php_archive_is_skipped_only_when_it_lacks_the_release(self) -> None:
        curl = 'curl() { printf "curl %s\\n" "$*" >>"$OUTTO"; printf "%s" "$HTTP_STATUS"; return "$CURL_EXIT"; }'
        for status, curl_exit, skipped in (("404", 0, True), ("200", 0, False), ("503", 0, False), ("000", 6, False)):
            with self.subTest(distro="Ubuntu", status=status):
                result = self.run_setup_modules("\n".join((
                    f"HTTP_STATUS={status} CURL_EXIT={curl_exit}", curl,
                    "DISTRO=Ubuntu CODENAME=plucky PHP_VER=8.4", "_repos", 'cat "$OUTTO"',
                )))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("https://ppa.launchpadcontent.net/ondrej/php/ubuntu/dists/plucky/InRelease", result.stdout)
                self.assertEqual("add-repository ppa:ondrej/php -y" not in result.stdout, skipped)

        for status, skipped in (("404", True), ("200", False)):
            with self.subTest(distro="Debian", status=status):
                result = self.run_setup_modules("\n".join((
                    f"HTTP_STATUS={status} CURL_EXIT=0", curl, "gpg() { return 1; }",
                    "DISTRO=Debian OS_ID=debian CODENAME=forky PHP_VER=8.6",
                    '_repos && rc=0 || rc=$?; cat "$OUTTO"; ls -A "$TEST_ROOT"; exit "$rc"',
                )))
                self.assertIn("https://packages.sury.org/php/dists/forky/InRelease", result.stdout)
                self.assertNotIn("apt\n", result.stdout)
                # When the archive has the release, an unusable signing key still stops the setup.
                self.assertEqual(result.returncode, 0 if skipped else 1, result.stdout + result.stderr)
                self.assertEqual("https://packages.sury.org/php/apt.gpg" not in result.stdout, skipped)

    def test_dependencies_follow_the_available_php_branch(self) -> None:
        apt_cache = """
apt-cache() {
    case "$1 $2" in
        "show php8.6") return 0 ;;
        "depends php") printf 'php\\n  Depends: php8.6\\n' ;;
        *) return 100 ;;
    esac
}"""
        for distro, codename, expected in (("Debian", "kali-rolling", "8.4"), ("Debian", "forky", "8.6"), ("Ubuntu", "resolute", "8.5")):
            with self.subTest(codename=codename):
                result = self.run_setup_modules("\n".join((
                    apt_cache, f"DISTRO={distro} CODENAME={codename} PHP_VER={expected}", "_depends", 'echo "USING $PHP_VER"',
                )))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("USING 8.6", result.stdout)
                required = next(line for line in result.stdout.splitlines() if line.startswith("install ")).split()
                self.assertIn("php8.6-fpm", required)
                self.assertIn("libxml2-dev", required)
                # Newer releases no longer have these, so they must not block the required set.
                for package in ("yasm", "libxml2", "php8.6-opcache"):
                    self.assertNotIn(package, required)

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
