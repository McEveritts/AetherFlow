#!/usr/bin/env python3
"""Round-3 security & operational parity regression tests."""

from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


def _resolve_openable_tmp_root() -> str:
    cand = Path(tempfile.gettempdir()).resolve()
    if all(os.access(p, os.R_OK | os.X_OK) for p in (cand, *cand.parents)):
        return str(cand)
    if Path("/tmp").is_dir() and os.access("/tmp", os.R_OK | os.W_OK | os.X_OK):
        return str(Path("/tmp").resolve())
    return str(cand)


RESOLVED_TMP_ROOT = _resolve_openable_tmp_root()


class Round3SecurityRegressionTests(unittest.TestCase):
    def test_common_sh_64hex_aes_ctypes_openssl_fallback_and_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory(prefix="af-r3-creds-", dir=RESOLVED_TMP_ROOT) as tmp:
            tmp_path = Path(tmp)
            fake_pkg_dir = tmp_path / "shadow_py"
            fake_pkg_dir.mkdir()
            # Force ImportError on `import cryptography` so common.sh MUST use the ctypes libcrypto path
            (fake_pkg_dir / "cryptography.py").write_text(
                'raise ImportError("simulated host without python3-cryptography")\n',
                encoding="utf-8",
            )

            env_dir = tmp_path / "etc_af"
            env_dir.mkdir()
            hex64_key = bytes(range(32)).hex()
            env_file = env_dir / "aetherflow.env"
            env_file.write_text(f"export AES_MASTER_KEY={hex64_key}\n", encoding="utf-8")

            creds_file = tmp_path / ".master.creds"
            lock_dir = tmp_path / "locks"
            lock_dir.mkdir()
            log_file = tmp_path / "install.log"

            base_env = {
                **os.environ,
                "PYTHONPATH": f"{fake_pkg_dir}{os.pathsep}{os.environ.get('PYTHONPATH', '')}",
                "AETHERFLOW_ENV_FILE": str(env_file),
                "AETHERFLOW_MASTER_CREDS_FILE": str(creds_file),
                "LOCK_DIR": str(lock_dir),
                "LOGFILE": str(log_file),
            }
            # Remove ambient MASTER_USER / MASTER_PASS / AES_MASTER_KEY so file loader is exercised
            for k in ("MASTER_USER", "MASTER_PASS", "AES_MASTER_KEY"):
                base_env.pop(k, None)

            # 1. Encrypt & persist new .master.creds using 64-hex key via ctypes OpenSSL fallback
            probe = (
                'set -euo pipefail\n'
                'source "$1"\n'
                'load_master_credentials\n'
                'sab_pw="$(derive_app_password "sabnzbd:admin")"\n'
                'sab_other="$(derive_app_password "sabnzbd:nzbkey")"\n'
                'printf "%s\\n%s\\n%s\\n%s\\n" "$MASTER_USER" "$MASTER_PASS" "$sab_pw" "$sab_other"\n'
            )
            r1 = subprocess.run(
                ["bash", "-c", probe, "--", str(ROOT / "packages/common.sh")],
                env=base_env,
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(r1.returncode, 0, r1.stderr)
            lines1 = r1.stdout.splitlines()
            self.assertEqual(len(lines1), 4)
            user1, pass1, sab_pw1, sab_other1 = lines1
            self.assertTrue(bool(user1))
            self.assertGreaterEqual(len(pass1), 16)
            self.assertNotEqual(sab_pw1, pass1)
            self.assertNotEqual(sab_pw1, sab_other1)

            raw_cipher = creds_file.read_text(encoding="utf-8").strip()
            parsed_cipher = json.loads(raw_cipher)
            self.assertTrue(str(parsed_cipher["password"]).startswith("enc:v1:"), raw_cipher)
            self.assertTrue(str(parsed_cipher["ha1"]).startswith("enc:v1:"), raw_cipher)

            # 2. Second invocation decrypts identical credentials & deterministic derived password
            r2 = subprocess.run(
                ["bash", "-c", probe, "--", str(ROOT / "packages/common.sh")],
                env=base_env,
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(r2.returncode, 0, r2.stderr)
            self.assertEqual(r2.stdout.splitlines(), lines1)

            # 3. Wrong AES_MASTER_KEY MUST fail closed and MUST NOT overwrite encrypted .master.creds
            bad_env_file = env_dir / "bad.env"
            bad_env_file.write_text("AES_MASTER_KEY=" + ("f" * 64) + "\n", encoding="utf-8")
            bad_env = {**base_env, "AETHERFLOW_ENV_FILE": str(bad_env_file)}
            r_bad = subprocess.run(
                ["bash", "-c", probe, "--", str(ROOT / "packages/common.sh")],
                env=bad_env,
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertNotEqual(r_bad.returncode, 0)
            self.assertEqual(creds_file.read_text(encoding="utf-8").strip(), raw_cipher)


    def test_common_sh_keeps_last_aes_master_key_and_validates_tar_archives(self) -> None:
        import tarfile
        import io

        with tempfile.TemporaryDirectory(prefix="af-r5-common-", dir=RESOLVED_TMP_ROOT) as tmp:
            root = Path(tmp)
            env_file = root / "aetherflow.env"
            stale_hex = bytes([0x11] * 32).hex()
            active_hex = bytes([0x22] * 32).hex()
            env_file.write_text(
                f"AES_MASTER_KEY={stale_hex}\nexport AES_MASTER_KEY={active_hex}\n",
                encoding="utf-8",
            )
            creds_file = root / ".master.creds"
            lock_dir = root / "lock"
            lock_dir.mkdir()
            env = {
                **os.environ,
                "AETHERFLOW_ENV_FILE": str(env_file),
                "AETHERFLOW_MASTER_CREDS_FILE": str(creds_file),
                "LOCK_DIR": str(lock_dir),
                "LOGFILE": "/dev/null",
            }
            for k in ("AES_MASTER_KEY", "MASTER_USER", "MASTER_PASS"):
                env.pop(k, None)

            proc = subprocess.run(
                [
                    "bash",
                    "-c",
                    f'source "{ROOT / "packages/common.sh"}" && '
                    'load_master_credentials && printf "%s" "$MASTER_PASS"',
                ],
                env=env,
                capture_output=True,
                text=True,
                check=True,
            )
            generated_pass = proc.stdout
            self.assertGreaterEqual(len(generated_pass), 16)
            # Removing stale_hex and keeping only active_hex must still decrypt cleanly
            env_file.write_text(f"AES_MASTER_KEY={active_hex}\n", encoding="utf-8")
            proc2 = subprocess.run(
                [
                    "bash",
                    "-c",
                    f'source "{ROOT / "packages/common.sh"}" && load_master_credentials && printf "%s" "$MASTER_PASS"',
                ],
                env=env,
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertEqual(proc2.stdout, generated_pass)

            # Verify af_validate_tar_archive rejects traversal & symlink archives
            bad_tar = root / "traversal.tar.gz"
            with tarfile.open(bad_tar, "w:gz") as tf:
                info = tarfile.TarInfo(name="../escaped.py")
                payload = b"print('bad')\n"
                info.size = len(payload)
                tf.addfile(info, io.BytesIO(payload))
            bad_res = subprocess.run(
                [
                    "bash",
                    "-c",
                    f'source "{ROOT / "packages/common.sh"}" && af_validate_tar_archive "{bad_tar}"',
                ],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(bad_res.returncode, 0)


    def test_verify_provenance_strips_auth_on_cross_origin_redirect(self) -> None:
        import importlib.util
        import urllib.request

        spec = importlib.util.spec_from_file_location(
            "af_verify_prov_r5", ROOT / "deploy/verify-provenance.py"
        )
        assert spec and spec.loader
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)

        self.assertTrue(mod._is_trusted_github_https_url("https://api.github.com/repos/a/b"))
        self.assertFalse(mod._is_trusted_github_https_url("http://api.github.com/repos/a/b"))
        self.assertFalse(mod._is_trusted_github_https_url("https://evil.example.com/repos/a/b"))

        handler = mod._StripAuthCrossOriginRedirectHandler()
        orig_req = urllib.request.Request(
            "https://api.github.com/repos/McEveritts/AetherFlow/attestations/sha256:" + ("a" * 64),
            headers={"Authorization": "Bearer test-token"},
        )
        redirected = handler.redirect_request(
            orig_req, None, 302, "Found", {}, "https://s3.amazonaws.com/bucket/blob"
        )
        assert redirected is not None
        self.assertNotIn("Authorization", redirected.headers)
        self.assertNotIn("Authorization", redirected.unredirected_hdrs)


    def test_round8_common_sh_af_logged_nofollow_and_log_retention_self_healing_and_setup_hygiene(self) -> None:
        import importlib.util

        with tempfile.TemporaryDirectory(prefix="af-r8-common-", dir=RESOLVED_TMP_ROOT) as tmp:
            tmp_path = Path(tmp)
            lock_dir = tmp_path / "locks"
            lock_dir.mkdir()
            boot_log = tmp_path / "boot.log"
            victim = tmp_path / "victim.txt"
            sym_log = tmp_path / "symlink.log"
            sym_log.symlink_to(victim)

            probe_symlink = f"""
set -euo pipefail
export LOCK_DIR={str(lock_dir)!r}
export LOGFILE={str(boot_log)!r}
source {str(ROOT / 'packages/common.sh')!r}
export LOGFILE={str(sym_log)!r}
af_logged echo "SHOULD_NOT_WRITE"
"""
            res_sym = subprocess.run(["bash", "-c", probe_symlink], capture_output=True, text=True, timeout=10)
            self.assertNotEqual(res_sym.returncode, 0)
            self.assertFalse(victim.exists(), "af_logged O_NOFOLLOW must never create symlink target")

            real_log = tmp_path / "install-test.log"
            probe_ok = f"""
set -euo pipefail
export LOCK_DIR={str(lock_dir)!r}
export LOGFILE={str(real_log)!r}
source {str(ROOT / 'packages/common.sh')!r}
my_shell_fn() {{ echo "SHELL_FN_OK"; }}
af_logged my_shell_fn
"""
            res_ok = subprocess.run(["bash", "-c", probe_ok], capture_output=True, text=True, timeout=10)
            self.assertEqual(res_ok.returncode, 0, msg=res_ok.stderr)
            self.assertIn("SHELL_FN_OK", real_log.read_text(encoding="utf-8"))

            # Verify deploy/log-retention.py rotates self_healing.log
            spec = importlib.util.spec_from_file_location(
                "af_log_retention_r8", ROOT / "deploy/log-retention.py"
            )
            assert spec and spec.loader
            mod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(mod)
            heal_dir = tmp_path / "heal_logs"
            heal_dir.mkdir()
            os.chmod(heal_dir, 0o750)
            heal_log = heal_dir / "self_healing.log"
            heal_log.write_bytes(b"H" * 1024)
            os.chmod(heal_log, 0o640)
            self.assertEqual(mod.retain_logs(str(heal_dir), max_bytes=256, keep=2), (1, []))
            self.assertTrue((heal_dir / "self_healing.log.af-retention.1").is_file())


    def test_round9_logs_confinement_manifest_fail_closed_and_nextcloud_vhost_scope(self) -> None:
        fin_src = (ROOT / "setup/modules/05-finalize.sh").read_text(encoding="utf-8")
        self.assertIn('-path "${af_root}/logs"', fin_src)
        self.assertIn('chmod 700 "${af_root}/logs"', fin_src)
        self.assertIn('-exec chmod 600 {} +', fin_src)

        for pkg in ("filebrowser", "nextcloud"):
            pkg_src = (ROOT / f"packages/package/install/installpackage-{pkg}").read_text(
                encoding="utf-8"
            )
            self.assertIn("install -d -m 0700 /opt/AetherFlow/logs", pkg_src)

        vw_src = (ROOT / "packages/package/install/installpackage-vaultwarden").read_text(
            encoding="utf-8"
        )
        self.assertNotIn("/opt/AetherFlow/logs", vw_src)
        self.assertIn("install -d -m 0750 /etc/vaultwarden", vw_src)
        self.assertIn("write_config_file /etc/vaultwarden/admin_token.txt 0600", vw_src)
        self.assertIn("write_config_file /etc/vaultwarden/vaultwarden.env 0600", vw_src)

        nc_src = (ROOT / "packages/package/install/installpackage-nextcloud").read_text(
            encoding="utf-8"
        )
        self.assertNotIn('sed -i', nc_src)
        self.assertIn("safe_config_python", nc_src)
        self.assertIn("write_config_file /etc/apache2/sites-available/nextcloud.conf 0644", nc_src)

        rm_src = (ROOT / "deploy/release-manager.sh").read_text(encoding="utf-8")
        self.assertIn("Failed to write snapshot SHA-256 manifest", rm_src)
        self.assertIn("AETHERFLOW_SKIP_PROVENANCE_VERIFY=1 is set", rm_src)

        # Functional test: state_snapshot fails closed if sha256sum fails
        writer_start = rm_src.index("write_atomic_private_file() {")
        writer_end = rm_src.index("\n}\n", writer_start) + 3
        snippet = (
            rm_src[writer_start:writer_end]
            + "\n"
            + rm_src[
                rm_src.index("has_python_sqlite3() {") : rm_src.index("\nsync_legacy_package_paths()")
            ]
        )
        with tempfile.TemporaryDirectory(prefix="af-r9-snap-") as tmp:
            tmp_path = Path(tmp)
            db_dir = tmp_path / "data"
            db_dir.mkdir()
            db_file = db_dir / "aetherflow.sqlite"
            import sqlite3

            conn = sqlite3.connect(db_file)
            conn.executescript("CREATE TABLE t (id INT); INSERT INTO t VALUES (1);")
            conn.commit()
            conn.close()

            bin_dir = tmp_path / "fakebin"
            bin_dir.mkdir()
            fake_sha = bin_dir / "sha256sum"
            fake_sha.write_text("#!/usr/bin/env bash\nexit 1\n", encoding="utf-8")
            fake_sha.chmod(0o755)

            probe = f"""
set -euo pipefail
export PATH="{bin_dir}:$PATH"
DRY_RUN=false
RESOLVED_DB_PATH={str(db_file)!r}
RESOLVED_DB_SOURCE="env"
RELEASE_DIR={str(tmp_path / 'rel')!r}
DATA_DIR={str(db_dir)!r}
SQLITE_DB="aetherflow.sqlite"
SNAPSHOT_TIMEOUT=5
atomic_publish_db_file() {{ cp "$2" "$3"; }}
sqlite_online_backup() {{ cp "$1" "$2"; }}
sqlite_integrity() {{ echo "ok"; }}
log_info() {{ :; }}
log_warn() {{ :; }}
log_error() {{ echo "ERR:$*" >&2; }}
{snippet}
state_snapshot
"""
            proc = subprocess.run(["bash", "-c", probe], capture_output=True, text=True, timeout=10)
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("Failed to compute snapshot SHA-256 manifest", proc.stderr)


if __name__ == "__main__":
    unittest.main()
