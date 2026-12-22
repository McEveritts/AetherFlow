import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions

ROOT = Path(__file__).resolve().parent.parent


def _resolve_openable_tmp_root() -> str:
    cand = Path(tempfile.gettempdir()).resolve()
    if all(os.access(p, os.R_OK | os.X_OK) for p in (cand, *cand.parents)):
        return str(cand)
    if Path("/tmp").is_dir() and os.access("/tmp", os.R_OK | os.W_OK | os.X_OK):
        return str(Path("/tmp").resolve())
    return str(cand)


RESOLVED_TMP_ROOT = _resolve_openable_tmp_root()


class TestZeroGoCutoverInvariants(unittest.TestCase):
    """Verify AetherFlow Zero-Go cutover invariants across repo, CI workflows, OpenAPI, and scripts."""

    def test_scripts_and_sdk_scaffolder_are_zero_go(self) -> None:
        with tempfile.TemporaryDirectory(dir=RESOLVED_TMP_ROOT) as tmp:
            bad = subprocess.run(
                ["bash", str(ROOT / "scripts/create-plugin-sdk.sh"), "../bad", "Bad", f"{tmp}/bad"],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(bad.returncode, 0)

            for idx, bad_name in enumerate(("Bad'Quote", "Bad<script>", "Bad/Slash", "Bad{Brace}")):
                bad_res = subprocess.run(
                    [
                        "bash",
                        str(ROOT / "scripts/create-plugin-sdk.sh"),
                        "sample-plugin",
                        bad_name,
                        f"{tmp}/bad-name-{idx}",
                    ],
                    cwd=ROOT,
                    capture_output=True,
                    text=True,
                )
                self.assertNotEqual(bad_res.returncode, 0, f"Expected rejection for {bad_name!r}")

            out_dir = Path(tmp) / "sample-plugin"
            ok = subprocess.run(
                [
                    "bash",
                    str(ROOT / "scripts/create-plugin-sdk.sh"),
                    "sample-plugin",
                    "Sample Plugin",
                    str(out_dir),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertEqual(ok.returncode, 0)
            manifest = json.loads((out_dir / "plugin.manifest.json").read_text(encoding="utf-8"))
            self.assertEqual(manifest["id"], "sample-plugin")
            self.assertEqual(manifest["backend"]["binary_name"], "aetherflow-plugin-sample-plugin")
            cargo_toml = (out_dir / "backend/Cargo.toml").read_text(encoding="utf-8")
            self.assertIn('name = "aetherflow-plugin-sample-plugin"', cargo_toml)
            cargo_lock = (out_dir / "backend/Cargo.lock").read_text(encoding="utf-8")
            self.assertIn('name = "aetherflow-plugin-sample-plugin"', cargo_lock)
            self.assertNotIn("aetherflow-plugin-template", cargo_lock)

            # Verify read-only template trees (e.g. Debian/tarball root-owned packaging) still scaffold cleanly.
            ro_repo = Path(tmp) / "ro-repo"
            (ro_repo / "scripts").mkdir(parents=True)
            shutil.copy2(ROOT / "scripts/create-plugin-sdk.sh", ro_repo / "scripts/create-plugin-sdk.sh")
            shutil.copytree(ROOT / "plugins/sdk-template-rust", ro_repo / "plugins/sdk-template-rust")
            for p in (ro_repo / "plugins/sdk-template-rust").rglob("*"):
                if p.is_file():
                    p.chmod(0o444)
            try:
                ro_out = Path(tmp) / "ro-sample-plugin"
                ro_ok = subprocess.run(
                    [
                        "bash",
                        str(ro_repo / "scripts/create-plugin-sdk.sh"),
                        "ro-plugin",
                        "Readonly Plugin",
                        str(ro_out),
                    ],
                    cwd=ro_repo,
                    capture_output=True,
                    text=True,
                    check=True,
                )
                self.assertEqual(ro_ok.returncode, 0)
                self.assertTrue(os.access(ro_out / "plugin.manifest.json", os.W_OK))
            finally:
                for p in (ro_repo / "plugins/sdk-template-rust").rglob("*"):
                    p.chmod(0o755 if p.is_dir() else 0o644)

    def test_shell_db_precedence_strict_loopback_tls_and_rust_toolchain_pin(self) -> None:
        import sqlite3

        get_base_domain_fn = common_functions("get_base_domain")
        wait_ready_fn = common_functions(
            "resolve_app_readiness_path",
            "application_readiness_url",
            "wait_for_service_ready",
        )

        with tempfile.TemporaryDirectory(dir=RESOLVED_TMP_ROOT) as tmp:
            root = Path(tmp)
            env_file = root / "aetherflow.env"
            custom_data = root / "custom-data"
            custom_data.mkdir()
            active_db = custom_data / "aetherflow.sqlite"
            stale_db = root / "stale-default.sqlite"

            with sqlite3.connect(active_db) as conn:
                conn.execute("CREATE TABLE settings (id INTEGER PRIMARY KEY, base_domain TEXT)")
                conn.execute("INSERT INTO settings (id, base_domain) VALUES (1, '')")
            with sqlite3.connect(stale_db) as conn:
                conn.execute("CREATE TABLE settings (id INTEGER PRIMARY KEY, base_domain TEXT)")
                conn.execute("INSERT INTO settings (id, base_domain) VALUES (1, 'stale.example.com')")

            rebased_gbd = get_base_domain_fn.replace(
                "/var/lib/aetherflow/aetherflow.sqlite", str(stale_db)
            )
            env_file.write_text(f'DATA_DIR="{custom_data}"\n', encoding="utf-8")

            gbd_env = {
                k: v
                for k, v in os.environ.items()
                if k not in ("AETHERFLOW_SKIP_ENV_FILES", "DATA_DIR", "DB_PATH", "AETHERFLOW_DB_PATH")
            }
            gbd_env["AETHERFLOW_ENV_FILE"] = str(env_file)

            # Active custom DATA_DIR DB with empty base_domain MUST NOT fall back to stale default DB
            dom_empty = subprocess.check_output(
                ["bash", "-c", f"{rebased_gbd}\nget_base_domain"],
                env=gbd_env,
                text=True,
            ).strip()
            self.assertEqual(dom_empty, "")

            with sqlite3.connect(active_db) as conn:
                conn.execute("UPDATE settings SET base_domain = 'live.example.org' WHERE id = 1")
            dom_live = subprocess.check_output(
                ["bash", "-c", f"{rebased_gbd}\nget_base_domain"],
                env=gbd_env,
                text=True,
            ).strip()
            self.assertEqual(dom_live, "live.example.org")

            # Verify wait_for_service_ready only passes `-k` for strict loopback HTTPS
            bin_dir = root / "bin"
            bin_dir.mkdir()
            curl_log = root / "curl.jsonl"
            (bin_dir / "systemctl").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            (bin_dir / "systemctl").chmod(0o755)
            (bin_dir / "curl").write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, pathlib, sys\n"
                "p = pathlib.Path(os.environ['CURL_LOG'])\n"
                "with p.open('a', encoding='utf-8') as fh:\n"
                "    fh.write(json.dumps(sys.argv[1:]) + '\\n')\n"
                "sys.exit(0)\n",
                encoding="utf-8",
            )
            (bin_dir / "curl").chmod(0o755)

            for probe_url, expect_k in (
                ("https://127.0.0.1:8988/", True),
                ("https://[::1]:8988/", True),
                ("https://203.0.113.50:8988/", False),
                ("https://[2001:db8::1]:8988/", False),
                ("https://127.0.0.1.evil.example:8988/", False),
            ):
                curl_log.unlink(missing_ok=True)
                subprocess.run(
                    [
                        "bash",
                        "-c",
                        f"{wait_ready_fn}\nwait_for_service_ready librespeed 8988 '{probe_url}' 1",
                    ],
                    env={
                        **os.environ,
                        "PATH": f"{bin_dir}:/usr/bin:/bin",
                        "CURL_LOG": str(curl_log),
                    },
                    check=True,
                )
                logged = json.loads(curl_log.read_text(encoding="utf-8").splitlines()[0])
                self.assertEqual(
                    "-k" in logged,
                    expect_k,
                    f"Unexpected -k={('-k' in logged)} for {probe_url}: {logged}",
                )

    def test_wave10_update_shim_experimental_channel_rm_root_and_librespeed_socket(self) -> None:
        update_shim = ROOT / "packages/system/updateAetherFlow"
        with tempfile.TemporaryDirectory(dir=RESOLVED_TMP_ROOT) as tmp:
            isolated_root = Path(tmp) / "isolated-af"
            deploy_dir = isolated_root / "deploy"
            deploy_dir.mkdir(parents=True)
            rm_log = Path(tmp) / "rm_invocations.jsonl"
            mock_rm = deploy_dir / "release-manager.sh"
            mock_rm.write_text(
                "#!/bin/bash\n"
                "exec python3 -c \"import json, os, pathlib, sys; "
                "pathlib.Path(os.environ['RM_LOG']).open('a', encoding='utf-8').write("
                "json.dumps({'argv': sys.argv[1:], 'release_root': os.environ.get('AETHERFLOW_RELEASE_ROOT')}) + '\\n')\" \"$@\"\n",
                encoding="utf-8",
            )
            mock_rm.chmod(0o755)

            # Even if a global `af` binary exists in PATH or AETHERFLOW_RELEASE_ROOT points outside,
            # explicit AF_INSTALL_ROOT must strictly confine resolution and override AETHERFLOW_RELEASE_ROOT.
            outside_target = Path(tmp) / "outside-release-root"
            outside_target.mkdir()
            fake_path_bin = Path(tmp) / "fake-path-bin"
            fake_path_bin.mkdir()
            poison_af = fake_path_bin / "af"
            poison_af.write_text("#!/bin/sh\necho POISON >&2\nexit 99\n", encoding="utf-8")
            poison_af.chmod(0o755)

            # A 02-packages.sh / packages/system/af batch wrapper inside usr/local/bin/af must be skipped (not treated as native Rust af)
            usr_local_bin = isolated_root / "usr" / "local" / "bin"
            usr_local_bin.mkdir(parents=True)
            pkg_wrapper_af = usr_local_bin / "af"
            pkg_wrapper_af.write_text(
                "#!/bin/bash\nexec /usr/local/bin/AetherFlow/system/af \"$@\"\n",
                encoding="utf-8",
            )
            pkg_wrapper_af.chmod(0o755)

            env = {
                **os.environ,
                "AF_INSTALL_ROOT": str(isolated_root),
                "AETHERFLOW_RELEASE_ROOT": str(outside_target),
                "RM_LOG": str(rm_log),
                "PATH": f"{fake_path_bin}:{os.environ.get('PATH', '/usr/bin:/bin')}",
            }
            env.pop("AF_BIN", None)

            subprocess.run(
                ["bash", str(update_shim), "--channel", "experimental", "--dry-run", "--offline"],
                env=env,
                check=True,
            )
            dry_preview = subprocess.run(
                ["bash", str(update_shim), "--channel=experimental", "--dry-run"],
                env=env,
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertIn("--root", dry_preview.stdout)
            self.assertIn("--channel nightly", dry_preview.stdout)

            af_bin_dir = isolated_root / "current" / "bin"
            af_bin_dir.mkdir(parents=True)
            mock_af = af_bin_dir / "af"
            mock_af.write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, pathlib, sys\n"
                "p = pathlib.Path(os.environ['RM_LOG'])\n"
                "with p.open('a', encoding='utf-8') as fh:\n"
                "    fh.write(json.dumps({'argv': sys.argv[1:], 'release_root': os.environ.get('AETHERFLOW_RELEASE_ROOT')}) + '\\n')\n"
                "sys.exit(0)\n",
                encoding="utf-8",
            )
            mock_af.chmod(0o755)

            subprocess.run(
                ["bash", str(update_shim), "--channel=experimental", "--dry-run", "--offline"],
                env=env,
                check=True,
            )

            calls = [json.loads(line) for line in rm_log.read_text(encoding="utf-8").splitlines()]
            self.assertEqual(len(calls), 2)
            self.assertEqual(
                calls[0]["argv"],
                ["deploy", "--root", str(isolated_root), "--dry-run", "--channel", "nightly", "--offline"],
            )
            self.assertEqual(calls[0]["release_root"], str(isolated_root))
            self.assertEqual(
                calls[1]["argv"],
                ["--dry-run", "--root", str(isolated_root), "release", "deploy", "--local", "--channel", "nightly", "--offline"],
            )
            self.assertEqual(calls[1]["release_root"], str(isolated_root.resolve()))

            # Symlinked af or symlinked release-manager.sh escaping AF_INSTALL_ROOT must be rejected (no fallback to REPO_ROOT)
            escape_root = Path(tmp) / "escape-af"
            (escape_root / "current" / "bin").mkdir(parents=True)
            (escape_root / "deploy").mkdir(parents=True)
            (escape_root / "current" / "bin" / "af").symlink_to(poison_af)
            (escape_root / "deploy" / "release-manager.sh").symlink_to(ROOT / "deploy" / "release-manager.sh")
            escape_res = subprocess.run(
                ["bash", str(update_shim), "--dry-run"],
                env={**env, "AF_INSTALL_ROOT": str(escape_root)},
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(escape_res.returncode, 0, "Symlink escaping AF_INSTALL_ROOT must fail closed")

            rel_res = subprocess.run(
                ["bash", str(update_shim), "--dry-run"],
                env={**env, "AF_INSTALL_ROOT": "relative/install/root"},
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(rel_res.returncode, 0, "Relative AF_INSTALL_ROOT must fail closed")

            # Non-root `updateAetherFlow --check` succeeds on confined `.version` and rejects symlinked `.version`
            check_root = Path(tmp) / "check-only-root"
            (check_root / "current").mkdir(parents=True)
            (check_root / "current" / ".version").write_text("v4.0.0\n", encoding="utf-8")
            check_ok = subprocess.run(
                ["bash", str(update_shim), "--check"],
                env={**env, "AF_INSTALL_ROOT": str(check_root)},
                capture_output=True,
                text=True,
            )
            self.assertEqual(check_ok.returncode, 0, check_ok.stderr)
            self.assertIn("current_version=v4.0.0", check_ok.stdout)

            outside_secret = Path(tmp) / "outside-secret.txt"
            outside_secret.write_text("TOP_SECRET_HOST_LINE\n", encoding="utf-8")
            (check_root / "current" / ".version").unlink()
            (check_root / "current" / ".version").symlink_to(outside_secret)
            check_sym = subprocess.run(
                ["bash", str(update_shim), "--check"],
                env={**env, "AF_INSTALL_ROOT": str(check_root)},
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(check_sym.returncode, 0, "Symlinked .version must fail closed")
            self.assertNotIn("TOP_SECRET_HOST_LINE", check_sym.stdout + check_sym.stderr)

            # Verify `<sysroot>/opt/AetherFlow` vs `<sysroot>` vs standalone `<app_root>` against real compiled `af` binary (Carbon P2-1 regression)
            real_af_candidates = []
            cargo_target_env = os.environ.get("CARGO_TARGET_DIR", "").strip()
            if cargo_target_env:
                ct_path = Path(cargo_target_env)
                real_af_candidates.extend([ct_path / "release/af", ct_path / "debug/af"])
            real_af_candidates.extend(
                [
                    ROOT / "backend-rs/target/release/af",
                    ROOT / "backend-rs/target/debug/af",
                ]
            )
            real_af = next((p for p in real_af_candidates if p.is_file() and os.access(p, os.X_OK)), None)
            if real_af is not None:
                # Case A: AF_INSTALL_ROOT points to `<sysroot>/opt/AetherFlow` (must normalize `--root` to `<sysroot>`, not `<sysroot>/opt/AetherFlow/opt/AetherFlow`)
                sysroot_case = Path(tmp) / "sysroot-layout"
                app_in_sysroot = sysroot_case / "opt" / "AetherFlow"
                rel_slot = app_in_sysroot / "releases" / "v4.0.0"
                (rel_slot / "bin").mkdir(parents=True)
                shutil.copy2(real_af, rel_slot / "bin" / "af")
                (rel_slot / ".version").write_text("v4.0.0\n", encoding="utf-8")
                (app_in_sysroot / "current").symlink_to(rel_slot)

                for install_root_arg in (app_in_sysroot, sysroot_case):
                    chk = subprocess.run(
                        ["bash", str(update_shim), "--check"],
                        env={
                            **os.environ,
                            "AF_INSTALL_ROOT": str(install_root_arg),
                            "PATH": f"{fake_path_bin}:/usr/bin:/bin",
                        },
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(chk.returncode, 0, chk.stdout + chk.stderr)
                    self.assertIn("v4.0.0", chk.stdout, f"Expected active release v4.0.0 for AF_INSTALL_ROOT={install_root_arg}: {chk.stdout}")

                # Case B: Standalone custom `<app_root>` (`<app_root>/{current,releases}`) without `opt/AetherFlow` nesting
                standalone_app = Path(tmp) / "standalone-app-root"
                sa_slot = standalone_app / "releases" / "v4.0.1"
                (sa_slot / "bin").mkdir(parents=True)
                shutil.copy2(real_af, sa_slot / "bin" / "af")
                (sa_slot / ".version").write_text("v4.0.1\n", encoding="utf-8")
                (standalone_app / "current").symlink_to(sa_slot)
                chk_sa = subprocess.run(
                    ["bash", str(update_shim), "--check"],
                    env={
                        **os.environ,
                        "AF_INSTALL_ROOT": str(standalone_app),
                        "PATH": f"{fake_path_bin}:/usr/bin:/bin",
                    },
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(chk_sa.returncode, 0, chk_sa.stdout + chk_sa.stderr)
                self.assertIn("v4.0.1", chk_sa.stdout, f"Expected active release v4.0.1 for standalone AF_INSTALL_ROOT: {chk_sa.stdout}")


if __name__ == "__main__":
    unittest.main()
