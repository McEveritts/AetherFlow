"""Execute catalog lifecycle helper contracts with isolated temporary paths."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import (  # noqa: E402
    common_functions,
    rebase_host_paths,
)


class CatalogLifecycleMatrix(unittest.TestCase):
    def test_unverified_garbage_and_html_fail_closed_and_digest_policy_is_required(self):
        with tempfile.TemporaryDirectory(prefix="af-digest-policy-") as tmp:
            root = Path(tmp)
            artifact = root / "artifact.bin"
            helper = common_functions("verify_sha256", "verify_download_sha256")
            helper += '\nprint_error() { printf "%s\\n" "$*" >&2; }; log_info() { :; }; curl() { return 22; }\nverify_download_sha256 "$1" radarr https://example.invalid/radarr.tar.gz\n'
            script_payload = b"#!/bin/sh\nexit 0\n"
            script_digest = hashlib.sha256(script_payload).hexdigest()
            clean_environment = {key: value for key, value in os.environ.items() if not key.startswith(("AF_", "AETHERFLOW_"))}
            for payload, environment, expected in (
                (b"", {}, False),
                (b"unverified-synthetic-payload", {}, False),
                (b"<!DOCTYPE html><html>error</html>", {}, False),
                (script_payload, {}, False),
                (script_payload, {"AF_REQUIRE_DOWNLOAD_SHA256": "1"}, False),
                (script_payload, {"AF_DOWNLOAD_SHA256": script_digest}, True),
                (script_payload, {"AF_REQUIRE_DOWNLOAD_SHA256": "1", "AF_DOWNLOAD_SHA256": script_digest}, True),
            ):
                artifact.write_bytes(payload)
                result = subprocess.run(
                    ["bash", "-euc", helper, "probe", str(artifact)],
                    env={**clean_environment, "LOGFILE": str(root / "checksum.log"), **environment},
                    text=True,
                    capture_output=True,
                )
                self.assertEqual(result.returncode == 0, expected, result.stdout + result.stderr)

    def test_download_checksum_accepts_matching_digest_and_companion_manifests(self):
        helper = (
            'log_info() { :; }\nlog_warn() { :; }\nprint_error() { printf "%s\\n" "$*" >&2; }\ncurl() { return 22; }\n'
            + common_functions("verify_sha256", "verify_download_sha256")
        )
        for manifest in (None, "sha256", "sha256sum", "manifest", "manifest-no-newline"):
            with self.subTest(manifest=manifest), tempfile.TemporaryDirectory(prefix="af-checksum-manifest-") as tmp:
                root = Path(tmp)
                helper_file = root / "helpers.sh"
                helper_file.write_text(helper, encoding="utf-8")
                payload = root / "payload.bin"
                payload.write_text("fixture download\n", encoding="utf-8")
                digest = hashlib.sha256(payload.read_bytes()).hexdigest()
                environment = {}
                suffix = ""
                if manifest is None:
                    environment["AF_DOWNLOAD_SHA256"] = digest.upper()
                elif manifest.startswith("manifest"):
                    suffix = "  release.bin" + ("" if manifest.endswith("no-newline") else "\n")
                    checksum = root / "SHA256SUMS"
                    checksum.write_text(digest + suffix, encoding="utf-8")
                    environment["AF_DOWNLOAD_CHECKSUM_FILE"] = str(checksum)
                else:
                    (root / ("payload.bin." + manifest)).write_text(digest + "\n", encoding="utf-8")
                program = 'source "$1"; LOGFILE="$AF_TEST_ROOT/checksum.log"; verify_download_sha256 "$2" threadfin https://fixture.invalid/release.bin'
                base_env = {key: value for key, value in os.environ.items() if not key.startswith(("AF_", "AETHERFLOW_"))}
                result = subprocess.run(
                    ["bash", "-euc", program, "fixture", str(helper_file), str(payload)],
                    env={**base_env, "AF_TEST_ROOT": str(root), **environment},
                    text=True,
                    capture_output=True,
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                if manifest is not None:
                    checksum = Path(environment["AF_DOWNLOAD_CHECKSUM_FILE"]) if environment else Path(str(payload) + "." + manifest)
                    checksum.write_text("0" * 64 + (suffix if manifest.startswith("manifest") else "\n"), encoding="utf-8")
                    result = subprocess.run(
                        ["bash", "-euc", program, "fixture", str(helper_file), str(payload)],
                        env={**base_env, "AF_TEST_ROOT": str(root), **environment},
                        text=True,
                        capture_output=True,
                    )
                    self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_fetch_and_run_rejects_skip_and_mismatch_checksums(self):
        with tempfile.TemporaryDirectory(prefix="af-fetch-and-run-") as tmp:
            root = Path(tmp)
            tmp_dir = root / "tmp"
            tmp_dir.mkdir()
            payload = '#!/bin/bash\nprintf "%s\\n" "$*" > "$AF_BOOTSTRAP_EXECUTED"\n'
            (root / "bootstrap-payload.sh").write_text(payload, encoding="utf-8")
            digest = hashlib.sha256(payload.encode()).hexdigest()
            execution_marker = root / "bootstrap-executed"
            provenance_log = root / "bootstrap-verification.log"
            provenance_log.write_text("", encoding="utf-8")
            helper = common_functions("fetch_and_run").replace("/tmp", str(tmp_dir))
            program = r'''
log_info() { :; }
print_error() { printf '%s\n' "$*" >&2; }
curl() {
    local destination="" argument
    while [[ "$#" -gt 0 ]]; do
        argument="$1"; shift
        if [[ "$argument" == -o ]]; then destination="$1"; shift; fi
    done
    cp -- "$AF_FIXTURE_ROOT/bootstrap-payload.sh" "$destination"
}
''' + helper + '\nfetch_and_run https://fixture.invalid/bootstrap "$1" --fixture-argument\n'
            for checksum in ("SKIP", "", "0" * 64, "g" * 64, "0" * 63, "0" * 65, digest, digest.upper()):
                with self.subTest(checksum=checksum):
                    execution_marker.unlink(missing_ok=True)
                    provenance_log.write_text("", encoding="utf-8")
                    result = subprocess.run(
                        ["/bin/bash", "-euc", program, "fixture", checksum],
                        env={
                            **os.environ,
                            "AF_FIXTURE_ROOT": str(root),
                            "TMPDIR": str(tmp_dir),
                            "AF_BOOTSTRAP_EXECUTED": str(execution_marker),
                            "LOGFILE": str(provenance_log),
                        },
                        text=True,
                        capture_output=True,
                        timeout=15,
                    )
                    if checksum.lower() == digest:
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                        self.assertEqual(execution_marker.read_text(encoding="utf-8"), "--fixture-argument\n")
                        self.assertIn(f"[BOOTSTRAP-PROVENANCE] url=https://fixture.invalid/bootstrap sha256={digest}", provenance_log.read_text(encoding="utf-8"))
                    else:
                        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                        self.assertFalse(execution_marker.exists())
                        self.assertEqual(provenance_log.read_text(encoding="utf-8"), "")
                    self.assertFalse(list(tmp_dir.glob("aetherflow-install-*.sh")))


class CatalogCredentialAndFailureTests(unittest.TestCase):
    def assert_success(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_managed_config_adapter_preserves_metadata_and_uses_atomic_replacement(self):
        with tempfile.TemporaryDirectory(prefix="af-managed-config-") as tmp:
            config = Path(tmp) / "managed/config.json"
            config.parent.mkdir(parents=True)
            config.write_text('{"operator": "retained"}\n', encoding="utf-8")
            config.chmod(0o600)
            before = config.stat()
            with config.open(encoding="utf-8") as old_descriptor:
                program = common_functions("safe_config_python") + r'''
safe_config_python "$1" <<'PYEOF'
import sys
with ManagedConfig(sys.argv[1]) as config:
    text = config.read_text()
    config.write_text(text + 'updated\n')
    assert config.read_text() == text + 'updated\n'
PYEOF
'''
                result = subprocess.run(["bash", "-euc", program, "fixture", str(config)], text=True, capture_output=True, timeout=10)
                self.assert_success(result)
                self.assertEqual(old_descriptor.read(), '{"operator": "retained"}\n')
            after = config.stat()
            self.assertNotEqual(after.st_ino, before.st_ino)
            self.assertEqual((after.st_uid, after.st_gid, after.st_mode, after.st_nlink), (before.st_uid, before.st_gid, before.st_mode, 1))
            self.assertEqual(config.read_text(encoding="utf-8"), '{"operator": "retained"}\nupdated\n')
            self.assertEqual(list(config.parent.glob(".af-config.*")), [])

    def test_managed_config_adapter_rejects_nonregular_targets(self):
        program = common_functions("safe_config_python", "validate_config_paths") + '\nvalidate_config_paths "$1"\n'
        for variant in ("fifo", "directory", "dangling-symlink"):
            with self.subTest(variant=variant), tempfile.TemporaryDirectory(prefix="af-nonregular-") as tmp:
                root = Path(tmp)
                config = root / "config.json"
                if variant == "fifo":
                    os.mkfifo(config)
                elif variant == "directory":
                    config.mkdir()
                else:
                    config.symlink_to(root / "missing-config.json")
                result = subprocess.run(["bash", "-euc", program, "fixture", str(config)], text=True, capture_output=True, timeout=10)
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertFalse((root / "missing-config.json").exists())

    def test_missing_master_credentials_generates_random_secret_and_znc_loopback_listener(self):
        with tempfile.TemporaryDirectory(prefix="af-master-creds-") as tmp:
            root = Path(tmp)
            helper = rebase_host_paths(common_functions("load_master_credentials"), root)
            body = (
                "log_info() { :; }\nlog_warn() { :; }\nprint_error() { printf '%s\\n' \"$*\" >&2; }\n"
                + helper
                + '\nunset MASTER_USER MASTER_PASS MASTER_HA1\nload_master_credentials\nprintf "%s\\n" "$MASTER_PASS"\n'
            )
            environment = {key: value for key, value in os.environ.items() if not key.startswith(("MASTER_", "AF_", "AETHERFLOW_"))}
            result = subprocess.run(["/bin/bash", "-euc", body], env=environment, text=True, capture_output=True)
            self.assert_success(result)
            password = result.stdout.strip()
            self.assertNotEqual(password, "adminadmin")
            self.assertRegex(password, r"^[0-9a-f]{32}$")
            credentials = root / "var/lib/aetherflow/.master.creds"
            self.assertEqual(credentials.stat().st_mode & 0o777, 0o600)
            self.assertEqual(credentials.parent.stat().st_mode & 0o777, 0o700)
            stored = json.loads(credentials.read_text(encoding="utf-8"))
            self.assertEqual(stored, {
                "username": "admin",
                "password": password,
                "ha1": hashlib.md5(f"admin:Welcome to AetherFlow:{password}".encode()).hexdigest(),
            })
            repeated = subprocess.run(["/bin/bash", "-euc", body], env=environment, text=True, capture_output=True)
            self.assert_success(repeated)
            self.assertEqual(repeated.stdout, result.stdout)


class R15SharedInstallerRegressions(unittest.TestCase):
    def test_companion_manifest_cannot_authorize_an_unrelated_filename_or_bare_digest(self):
        helper = common_functions("verify_sha256", "verify_download_sha256", "download_file")
        payload_bytes = b"fixture-release-archive-bytes\n"
        digest = hashlib.sha256(payload_bytes).hexdigest()
        for listing in ("{digest}  other.tar.gz\n", "{digest}\n"):
            with self.subTest(listing=listing), tempfile.TemporaryDirectory(prefix="af-companion-manifest-") as tmp:
                root = Path(tmp)
                (root / "release.tar.gz").write_bytes(payload_bytes)
                program = (
                    "log_info() { :; }\nlog_warn() { :; }\nprint_error() { printf '%s\\n' \"$*\" >&2; }\n"
                    r'''
curl() {
    local dest="" url="" prev="" arg
    for arg in "$@"; do
        if [[ "$prev" == "-o" ]]; then dest="$arg"; fi
        if [[ "$arg" == https://* ]]; then url="$arg"; fi
        prev="$arg"
    done
    case "${url##*/}" in
        release.tar.gz) cp -- "$AF_TEST_ROOT/release.tar.gz" "$dest" ;;
        checksums.txt) printf '%s' "$AF_TEST_CHECKSUM_LISTING" > "$dest" ;;
        *) return 22 ;;
    esac
}
'''
                    + helper
                    + '\ndownload_file https://fixture.invalid/release.tar.gz "$AF_TEST_ROOT/artifact"\n'
                )
                base_env = {key: value for key, value in os.environ.items() if not key.startswith(("AF_", "AETHERFLOW_"))}
                result = subprocess.run(
                    ["bash", "-euc", program],
                    env={
                        **base_env,
                        "AF_TEST_ROOT": str(root),
                        "LOGFILE": str(root / "helper.log"),
                        "TMPDIR": str(root),
                        "AF_TEST_CHECKSUM_LISTING": listing.format(digest=digest),
                    },
                    text=True,
                    capture_output=True,
                    timeout=20,
                )
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)


class R17ShellInstallerRegressions(unittest.TestCase):
    def test_bash_lock_helpers_cleanup_legacy_swizzin_receipts_and_reject_symlinks(self):
        with tempfile.TemporaryDirectory(prefix="af-lock-helpers-") as tmp:
            root = Path(tmp)
            (root / "install").mkdir()
            (root / "etc/Swizzin").mkdir(parents=True)
            (root / "srv").mkdir()
            helpers = rebase_host_paths(
                common_functions(
                    "af_ensure_lock_dir",
                    "lock_path",
                    "retained_lock_path",
                    "legacy_swizzin_lock_path",
                    "remove_legacy_swizzin_lock",
                    "has_lock",
                    "write_lock",
                    "remove_lock",
                ),
                root,
            )
            common_file = root / "common.sh"
            common_file.write_text(
                "log_info() { :; }\nlog_warn() { :; }\nprint_error() { printf '%s\\n' \"$*\" >&2; }\n"
                "purge_app_backups() { :; }\n"
                + helpers,
                encoding="utf-8",
            )

            def run_shell(snippet):
                return subprocess.run(
                    ["bash", "-euc", f'source "{common_file}"; {snippet}'],
                    env={
                        **os.environ,
                        "LOCK_DIR": str(root / "install"),
                        "LOGFILE": str(root / "helper.log"),
                        "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
                        "AF_CERTBOT_SYNC_BIN": str(root / "missing-certbot-sync"),
                    },
                    text=True,
                    capture_output=True,
                    timeout=15,
                )

            legacy = root / "etc/Swizzin/.threadfin.lock"
            legacy.write_text("PORT=18989\n", encoding="utf-8")

            # `write_lock` writes canonical lock and cleans up superseded legacy /etc/Swizzin receipt
            wrote = run_shell("write_lock threadfin")
            self.assertEqual(wrote.returncode, 0, wrote.stdout + wrote.stderr)
            self.assertTrue((root / "install/.threadfin.lock").is_file())
            self.assertFalse(legacy.exists())

            # `remove_lock` removes both canonical and legacy /etc/Swizzin receipts
            legacy.write_text("PORT=18989\n", encoding="utf-8")
            removed = run_shell("remove_lock threadfin")
            self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
            self.assertFalse((root / "install/.threadfin.lock").exists())
            self.assertFalse(legacy.exists())

            # Symlinked legacy and canonical locks are rejected by shell helpers without touching outside target
            outside = root / "srv/outside-lock"
            outside.write_text("installed\n", encoding="utf-8")
            legacy.symlink_to(outside)
            failed_write = run_shell("write_lock threadfin")
            self.assertNotEqual(failed_write.returncode, 0, failed_write.stdout + failed_write.stderr)
            self.assertFalse((root / "install/.threadfin.lock").exists())
            sym_remove = run_shell("remove_lock threadfin")
            self.assertNotEqual(sym_remove.returncode, 0, sym_remove.stdout + sym_remove.stderr)
            self.assertTrue(outside.is_file())
            legacy.unlink()

            canonical = root / "install/.threadfin.lock"
            canonical.symlink_to(outside)
            has_sym = run_shell("has_lock threadfin")
            self.assertNotEqual(has_sym.returncode, 0)
            write_sym = run_shell("write_lock threadfin")
            self.assertNotEqual(write_sym.returncode, 0)
            self.assertTrue(outside.is_file())

    def test_removers_use_safe_tree_deletion_and_refuse_mounts_and_symlink_parents(self):
        for path in (ROOT / "packages/package/remove").glob("removepackage-*"):
            self.assertNotRegex(path.read_text(encoding="utf-8"), r"\brm\s+-[rf]*r[rf]*f\b", path.name)
        helpers = (
            "log_info() { :; }\nlog_warn() { :; }\nprint_error() { printf '%s\\n' \"$*\" >&2; }\n"
            + common_functions("safe_rm_rf")
        )
        with tempfile.TemporaryDirectory(prefix="af-safe-rm-rf-") as tmp:
            root = Path(tmp)
            common_file = root / "common.sh"
            common_file.write_text(helpers, encoding="utf-8")

            def run_shell(snippet):
                return subprocess.run(
                    ["bash", "-euc", f'source "{common_file}"; {snippet}'],
                    env={**os.environ, "AF_FIXTURE_ROOT": str(root), "LOGFILE": str(root / "helper.log")},
                    text=True,
                    capture_output=True,
                    timeout=15,
                )

            sentinel = root / "srv/operator-data/sentinel"
            sentinel.parent.mkdir(parents=True)
            sentinel.write_text("unrelated\n", encoding="utf-8")
            (root / "opt").mkdir()
            target = root / "opt/bazarr"
            target.symlink_to(sentinel.parent, target_is_directory=True)
            removed = run_shell('safe_rm_rf "$AF_FIXTURE_ROOT/opt/bazarr/"')
            self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
            self.assertFalse(target.is_symlink())
            self.assertEqual(sentinel.read_text(encoding="utf-8"), "unrelated\n")
            target.symlink_to(sentinel.parent, target_is_directory=True)
            refused = run_shell('safe_rm_rf "$AF_FIXTURE_ROOT/opt/bazarr/sentinel"')
            self.assertNotEqual(refused.returncode, 0)
            self.assertEqual(sentinel.read_text(encoding="utf-8"), "unrelated\n")
            target.unlink()
            target.mkdir()
            mounted_sentinel = target / "sentinel"
            mounted_sentinel.write_text("mounted-data\n", encoding="utf-8")
            refused = run_shell('mountpoint() { return 0; }; safe_rm_rf "$AF_FIXTURE_ROOT/opt/bazarr"')
            self.assertNotEqual(refused.returncode, 0)
            self.assertEqual(mounted_sentinel.read_text(encoding="utf-8"), "mounted-data\n")


if __name__ == "__main__":
    unittest.main()
