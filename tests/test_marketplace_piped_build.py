import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import installer_common_functions as common_functions
from test_youtube_packages import COMMON, OVERRIDES, PACKAGE_MANAGER, RUNUSER_MOCK


REPO = Path(__file__).resolve().parents[1]
PIPED_INSTALLER = REPO / "packages/package/install/installpackage-piped"


# Extra shell overrides layered on top of test_youtube_packages.COMMON so we can
# exercise the rustup toolchain-copy branch (system rustc < 1.89) cleanly.
TOOLCHAIN_COMMON_EXTRA = r'''
stat() {
    if [[ "$1" == -c && "$2" == %u ]]; then
        case "$3" in
            "$TEST_ROOT/mock-bin/cargo"|"$TEST_ROOT/mock-bin/rustc"|"$TEST_ROOT/opt/rust/toolchains/"*/bin/rustc|"$TEST_ROOT/opt/rust/toolchains/"*/bin/cargo)
                printf '0\n'
                return 0
                ;;
        esac
    fi
    command stat "$@"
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
        if [[ "$1" == rustc && "${2:-}" == --version ]]; then
            printf 'rustc %s (system-fixture)\n' "${MOCK_SYSTEM_RUSTC_VERSION:-1.85.1}"
            return 0
        fi
        if [[ "$1" == */rust-toolchain-*/bin/rustc && "${2:-}" == --version ]]; then
            "$1" --version
            return $?
        fi
        if [[ "$1" == npm ]]; then return 0; fi
        if [[ "$1" == cargo ]]; then
            if [[ "${MOCK_FAIL_CARGO:-0}" == 1 ]]; then
                printf 'error: simulated cargo build failure\n' >&2
                return 101
            fi
            local release="$INSTALL_DIR/proxy/target/release"
            mkdir -p "$release/deps"
            printf 'compiled Piped proxy\n' > "$release/deps/piped_proxy-fixture"
            ln "$release/deps/piped_proxy-fixture" "$release/piped-proxy"
        elif [[ "$*" == *gradlew* ]]; then
            mkdir -p "${@: -1}/build/libs"
            touch "${@: -1}/build/libs/piped-1.0-all.jar"
        elif [[ "$*" == *pnpm* ]]; then
            mkdir -p "$INSTALL_DIR/frontend/dist"
            printf 'Piped frontend' > "$INSTALL_DIR/frontend/dist/index.html"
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


def _build_filtered_bin_dir(target_dir: Path, exclude: set[str]) -> Path:
    """Create a bin directory symlinking standard utilities except excluded names."""
    target_dir.mkdir(parents=True, exist_ok=True)
    search_dirs = ("/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin")
    seen: set[str] = set()
    for directory in search_dirs:
        src_dir = Path(directory)
        if not src_dir.is_dir():
            continue
        for entry in src_dir.iterdir():
            name = entry.name
            if name in exclude or name in seen:
                continue
            if os.access(entry, os.X_OK) and not entry.is_dir():
                (target_dir / name).symlink_to(entry)
                seen.add(name)
    return target_dir


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "Requires Linux Bash")
class PipedBuildProxyHardeningTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="af-piped-build-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for directory in (
            "etc/systemd/system",
            "etc/aetherflow",
            "var/lib",
            "var/log/aetherflow",
            "var/backups",
            "opt",
            "install",
            "tmp",
            "mock-bin",
            "systemd-state",
        ):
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

        self.command_path = os.pathsep.join((
            str(self.root / "mock-bin"),
            str(Path(sys.executable).parent),
            os.environ.get("PATH", ""),
        ))

        helpers = common_functions(
            "af_set_stage",
            "af_write_failure_receipt",
            "af_create_recovery_backup_dir",
            "safe_config_python",
            "validate_config_paths",
            "write_config_file",
            "set_config_value",
            "node_build",
            "write_app_version",
            "systemd_unit_inactive",
            "stop_systemd_unit",
            "quiesce_services_for_rollback",
            "purge_systemd_unit",
            "safe_rm_rf",
            "safe_restore_path_from_backup",
            "backup_postgresql_database",
            "restore_postgresql_database",
        )
        (self.root / "common.sh").write_text(COMMON + self.rewrite(helpers) + TOOLCHAIN_COMMON_EXTRA)
        (self.root / "overrides.sh").write_text(OVERRIDES)
        helper = self.rewrite((REPO / "packages/youtube-common.sh").read_text())
        (self.root / "youtube-common.sh").write_text(helper)

    def rewrite(self, source: str) -> str:
        return re.sub(
            r"/(?:etc|opt|var/lib|var/log|var/backups|tmp)/",
            lambda match: str(self.root) + match.group(),
            source,
        )

    def add_fake_rust_toolchain(self, name: str, version: str) -> Path:
        tc_bin = self.root / "opt/rust/toolchains" / name / "bin"
        tc_bin.mkdir(parents=True, exist_ok=True)
        rustc = tc_bin / "rustc"
        rustc.write_text(f"#!/bin/sh\nprintf 'rustc {version} (fixture)\\n'\n")
        rustc.chmod(0o755)
        cargo = tc_bin / "cargo"
        cargo.write_text("#!/bin/sh\nexit 0\n")
        cargo.chmod(0o755)
        return tc_bin.parent

    def run_piped_install(self, path_override: str | None = None, **environment) -> subprocess.CompletedProcess:
        source = PIPED_INSTALLER.read_text()
        source = self.rewrite(source)
        # Ensure real /root/.rustup or /usr/local/rustup on the developer host
        # cannot interfere with our isolated fixture toolchains.
        source = source.replace("/root/.rustup/", f"{self.root}/root/.rustup/")
        source = source.replace("/usr/local/rustup/", f"{self.root}/usr/local/rustup/")
        source = source.replace("/root/.cargo/", f"{self.root}/root/.cargo/")
        source = source.replace("/usr/local/cargo/", f"{self.root}/usr/local/cargo/")
        source = source.replace("${SELF_DIR}/../../common.sh", str(self.root / "common.sh"))
        source = source.replace("${SELF_DIR}/../../youtube-common.sh", str(self.root / "youtube-common.sh"))
        source = source.replace("youtube_init piped", 'source "$TEST_ROOT/overrides.sh"\nyoutube_init piped')
        script_path = self.root / "install-piped.sh"
        script_path.write_text(source)
        run_env = dict(
            os.environ,
            TEST_ROOT=str(self.root),
            AF_PROC_ROOT=str(self.root / "proc"),
            PATH=path_override if path_override is not None else self.command_path,
            **environment,
        )
        (self.root / ".af-test-env.json").write_text(
            json.dumps({k: v for k, v in run_env.items() if k.startswith(("TEST_", "MOCK_"))})
        )
        return subprocess.run(["bash", str(script_path)], text=True, capture_output=True, env=run_env)

    def _parse_failure_receipts(self, stderr: str) -> list[dict]:
        return [
            json.loads(line.removeprefix("AF_DIAG_FAILURE="))
            for line in stderr.splitlines()
            if line.startswith("AF_DIAG_FAILURE=")
        ]

    def test_toolchain_copy_branch_succeeds_and_cleans_up_temp_dir(self):
        self.add_fake_rust_toolchain("1.91.0", "1.91.0")
        result = self.run_piped_install(MOCK_SYSTEM_RUSTC_VERSION="1.85.1")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue((self.root / "install/.piped.lock").exists())
        leftover = list((self.root / "var/lib/piped").glob("rust-toolchain-*"))
        self.assertEqual(leftover, [], f"Temporary toolchain copy was not cleaned up: {leftover}")

    def test_toolchain_cleanup_failure_warns_without_failing_install_when_mountpoint_missing(self):
        self.add_fake_rust_toolchain("1.91.0", "1.91.0")
        no_mountpoint_bin = _build_filtered_bin_dir(self.root / "no-mountpoint-bin", {"mountpoint"})
        restricted_path = os.pathsep.join((str(self.root / "mock-bin"), str(no_mountpoint_bin)))

        result = self.run_piped_install(path_override=restricted_path, MOCK_SYSTEM_RUSTC_VERSION="1.85.1")
        self.assertEqual(
            result.returncode,
            0,
            f"Cleanup failure for temporary Rust toolchain must warn, not abort install:\nSTDOUT:\n{result.stdout}\nSTDERR:\n{result.stderr}",
        )
        self.assertTrue((self.root / "install/.piped.lock").exists())
        self.assertIn("Could not remove temporary Rust toolchain copy", result.stderr)
        self.assertIn("mountpoint command not found", result.stderr)
        leftover = list((self.root / "var/lib/piped").glob("rust-toolchain-*"))
        self.assertEqual(len(leftover), 1, "Expected temp toolchain dir to remain when safe_rm_rf refuses")

        # Subsequent run with mountpoint available cleans up the stale toolchain copy.
        second = self.run_piped_install(MOCK_SYSTEM_RUSTC_VERSION="1.85.1")
        self.assertEqual(second.returncode, 0, second.stdout + second.stderr)
        self.assertEqual(list((self.root / "var/lib/piped").glob("rust-toolchain-*")), [])

    def test_rejected_old_toolchain_cleanup_failure_still_tries_newer_toolchain(self):
        self.add_fake_rust_toolchain("1.86.0", "1.86.0")
        self.add_fake_rust_toolchain("1.91.0", "1.91.0")
        no_mountpoint_bin = _build_filtered_bin_dir(self.root / "no-mountpoint-bin-loop", {"mountpoint"})
        restricted_path = os.pathsep.join((str(self.root / "mock-bin"), str(no_mountpoint_bin)))

        result = self.run_piped_install(path_override=restricted_path, MOCK_SYSTEM_RUSTC_VERSION="1.85.1")
        self.assertEqual(
            result.returncode,
            0,
            f"Cleanup failure on an older candidate toolchain must not abort before trying >=1.89:\n{result.stdout}\n{result.stderr}",
        )
        self.assertTrue((self.root / "install/.piped.lock").exists())
        self.assertIn("Could not remove temporary Rust toolchain copy", result.stderr)

    def test_mid_build_cargo_failure_cleans_temp_toolchain_and_emits_loud_receipt(self):
        self.add_fake_rust_toolchain("1.91.0", "1.91.0")
        result = self.run_piped_install(MOCK_SYSTEM_RUSTC_VERSION="1.85.1", MOCK_FAIL_CARGO="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.root / "install/.piped.lock").exists())
        self.assertEqual(list((self.root / "var/lib/piped").glob("rust-toolchain-*")), [])
        receipts = self._parse_failure_receipts(result.stderr)
        self.assertEqual(len(receipts), 1, result.stderr)
        self.assertEqual(receipts[0]["stage"], "build_proxy")
        self.assertIn("Piped-Proxy cargo build failed", receipts[0]["summary"])

    def test_missing_rust_189_toolchain_emits_loud_receipt(self):
        result = self.run_piped_install(MOCK_SYSTEM_RUSTC_VERSION="1.85.1")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.root / "install/.piped.lock").exists())
        receipts = self._parse_failure_receipts(result.stderr)
        self.assertEqual(len(receipts), 1, result.stderr)
        self.assertEqual(receipts[0]["stage"], "build_proxy")
        self.assertIn("Piped-Proxy requires Rust >= 1.89", receipts[0]["summary"])

    def test_publish_piped_artifact_safely_emits_diagnostic_reasons(self):
        source = PIPED_INSTALLER.read_text()
        start = source.index("publish_piped_artifact_safely() {")
        end = source.index("\n}\n", start) + 3
        publish_fn = source[start:end]

        work = self.root / "pub-diag"
        work.mkdir()
        valid_src = work / "src.bin"
        valid_src.write_text("payload")
        missing_src = work / "missing.bin"
        dst_symlink = work / "dst-link.bin"
        dst_symlink.symlink_to(valid_src)
        sym_dir = work / "sym-dir"
        sym_dir.symlink_to(work)

        cases = (
            ("missing source", str(missing_src), str(work / "out1.bin"), "failed to stat source file"),
            ("symlink destination", str(valid_src), str(dst_symlink), "not a regular file"),
            ("symlinked ancestor dir", str(valid_src), str(sym_dir / "out2.bin"), "failed to open directory component"),
            ("relative path", "relative/src.bin", str(work / "out3.bin"), "must be absolute"),
        )
        for label, src, dst, expected in cases:
            with self.subTest(case=label):
                cmd = f'{publish_fn}\npublish_piped_artifact_safely "{src}" "{dst}" "0644" "root" ""\n'
                res = subprocess.run(["bash", "-c", cmd], text=True, capture_output=True)
                self.assertNotEqual(res.returncode, 0, f"{label} unexpectedly succeeded")
                combined = (res.stdout + res.stderr).strip()
                self.assertTrue(combined, f"{label} failed silently with no diagnostic message")
                self.assertIn(expected, combined)

    def test_safe_rm_rf_refusals_remain_intact(self):
        target = self.root / "var/lib/piped/keep-me"
        target.mkdir(parents=True)
        (target / "sentinel").write_text("alive")

        sym_parent = self.root / "var/lib/piped-link"
        sym_parent.symlink_to(self.root / "var/lib/piped")

        no_mountpoint_bin = _build_filtered_bin_dir(self.root / "no-mountpoint-rm", {"mountpoint"})

        # 1. Shared root refusal
        r1 = subprocess.run(
            ["bash", "-c", f'source "{self.root}/common.sh"; safe_rm_rf /var/lib'],
            text=True,
            capture_output=True,
            env=dict(os.environ, TEST_ROOT=str(self.root), PATH=self.command_path),
        )
        self.assertNotEqual(r1.returncode, 0)

        # 2. Traversal refusal
        r2 = subprocess.run(
            ["bash", "-c", f'source "{self.root}/common.sh"; safe_rm_rf "{target}/../keep-me"'],
            text=True,
            capture_output=True,
            env=dict(os.environ, TEST_ROOT=str(self.root), PATH=self.command_path),
        )
        self.assertNotEqual(r2.returncode, 0)

        # 3. Symlinked parent directory refusal via validate_config_paths
        r3 = subprocess.run(
            ["bash", "-c", f'source "{self.root}/common.sh"; safe_rm_rf "{sym_parent}/keep-me"'],
            text=True,
            capture_output=True,
            env=dict(os.environ, TEST_ROOT=str(self.root), PATH=self.command_path),
        )
        self.assertNotEqual(r3.returncode, 0)

        # 4. Missing mountpoint refusal
        r4 = subprocess.run(
            ["bash", "-c", f'source "{self.root}/common.sh"; safe_rm_rf "{target}"'],
            text=True,
            capture_output=True,
            env=dict(os.environ, TEST_ROOT=str(self.root), PATH=str(no_mountpoint_bin)),
        )
        self.assertNotEqual(r4.returncode, 0)
        self.assertTrue((target / "sentinel").exists(), "Target must remain untouched when safe_rm_rf refuses")


if __name__ == "__main__":
    unittest.main()
