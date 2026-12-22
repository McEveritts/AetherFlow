"""Update-channel (Stable / Nightly) installer and remover tests for Jellyfin."""

import hashlib
import os
import subprocess
import unittest
from pathlib import Path

from tests.installer_test_helpers import ROOT
from tests.test_apt_exact_versions import SyntheticAptEnvironment

REMOVE_JELLYFIN = ROOT / "packages/package/remove/removepackage-jellyfin"


class JellyfinUpdateChannelTests(unittest.TestCase):
    def _configure_env(self, env: SyntheticAptEnvironment, arch="amd64"):
        (env.root / "etc/os-release").write_text(
            'ID=debian\nVERSION_CODENAME=bookworm\nVERSION_ID="12"\n',
            encoding="utf-8",
        )
        (env.root / "etc/jellyfin/network.xml").write_text(
            "<NetworkConfiguration><InternalHttpPort>8096</InternalHttpPort></NetworkConfiguration>\n",
            encoding="utf-8",
        )
        env.write_executable(
            env.bin_dir / "dpkg",
            f"""#!/usr/bin/env python3
import os, subprocess, sys
if len(sys.argv) >= 2 and sys.argv[1] == "--print-architecture":
    print("{arch}")
    sys.exit(0)
if os.path.exists("/usr/bin/dpkg"):
    sys.exit(subprocess.run(["/usr/bin/dpkg", *sys.argv[1:]]).returncode)
sys.exit(0)
""",
        )

    def _run_jellyfin_install(self, env, extra_env=None, use_real_key_helper=False, seed_stub=None):
        raw = (ROOT / "packages/package/install/installpackage-jellyfin").read_text(encoding="utf-8")
        rebased = env.rebase(raw)
        self.assertEqual(env.find_unrebased_paths(rebased), [])
        script_path = env.root / "packages/package/install/installpackage-jellyfin"
        script_path.parent.mkdir(parents=True, exist_ok=True)
        key_stub = (
            ""
            if use_real_key_helper
            else 'install_apt_signing_key() { mkdir -p "$(dirname "$2")"; printf \'synth-key\\n\' > "$2"; }\n'
        )
        inject = (
            "require_root() { :; }\n"
            "wait_for_service_ready() { :; }\n"
            + (seed_stub if seed_stub is not None else "seed_jellyfin_master_user() { :; }\n")
            + key_stub
        )
        rebased = rebased.replace("\nrequire_root\n", "\n" + inject + "\nrequire_root\n", 1)
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)
        return subprocess.run(
            ["bash", str(script_path)],
            env=env.env(extra_env),
            text=True,
            capture_output=True,
            timeout=60,
        )

    def _run_jellyfin_remove(self, env, extra_env=None):
        raw = REMOVE_JELLYFIN.read_text(encoding="utf-8")
        rebased = env.rebase(raw)
        self.assertEqual(env.find_unrebased_paths(rebased), [])
        script_path = env.root / "packages/package/remove/removepackage-jellyfin"
        script_path.parent.mkdir(parents=True, exist_ok=True)
        inject = (
            "require_root() { :; }\n"
            "purge_systemd_unit() { :; }\n"
            "purge_system_user() { :; }\n"
        )
        rebased = rebased.replace("\nrequire_root\n", "\n" + inject + "\nrequire_root\n", 1)
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)
        return subprocess.run(
            ["bash", str(script_path)],
            env=env.env(extra_env),
            text=True,
            capture_output=True,
            timeout=25,
        )

    def test_stable_behaviour_unchanged(self):
        repo = {
            "jellyfin": ["12.2+deb12", "12.4+deb12"],
            "jellyfin-server": ["12.2+deb12", "12.4+deb12"],
            "jellyfin-web": ["12.2+deb12", "12.4+deb12"],
        }
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            res = self._run_jellyfin_install(env)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            sources = (env.root / "etc/apt/sources.list.d/jellyfin.sources").read_text(encoding="utf-8")
            self.assertIn("URIs: https://repo.jellyfin.org/debian", sources)
            self.assertIn("Suites: bookworm", sources)
            self.assertIn("Components: main\n", sources)
            self.assertNotIn("unstable", sources)
            self.assertEqual(
                (env.root / "var/lib/jellyfin/.af-version").read_text(encoding="utf-8").strip(),
                "12.4+deb12",
            )

    def test_nightly_with_target_version_uses_unstable_and_lockstep(self):
        repo = {
            "jellyfin": ["12.4+deb12", "2026120716+deb12", "2026121421+deb12"],
            "jellyfin-server": ["12.4+deb12", "2026120716+deb12", "2026121421+deb12"],
            "jellyfin-web": ["12.4+deb12", "2026120716+deb12", "2026121421+deb12"],
        }
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            res = self._run_jellyfin_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "nightly",
                    "AF_TARGET_VERSION": "2026120716+deb12",
                    "AF_VERSION_SCHEME": "date",
                },
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            sources = (env.root / "etc/apt/sources.list.d/jellyfin.sources").read_text(encoding="utf-8")
            self.assertIn("Components: main unstable\n", sources)
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            jf_cmd = install_cmds[-1]
            self.assertIn("jellyfin=2026120716+deb12", jf_cmd)
            self.assertIn("jellyfin-server=2026120716+deb12", jf_cmd)
            self.assertIn("jellyfin-web=2026120716+deb12", jf_cmd)
            state = env.dpkg_state()
            self.assertEqual(state["jellyfin"]["version"], "2026120716+deb12")
            self.assertEqual(state["jellyfin-server"]["version"], "2026120716+deb12")
            self.assertEqual(state["jellyfin-web"]["version"], "2026120716+deb12")
            self.assertEqual(
                (env.root / "var/lib/jellyfin/.af-version").read_text(encoding="utf-8").strip(),
                "2026120716+deb12",
            )

    def test_nightly_without_target_version_resolves_newest_unstable(self):
        repo = {
            "jellyfin": ["12.4+deb12", "2026120716+deb12", "2026121421+deb12"],
            "jellyfin-server": ["12.4+deb12", "2026120716+deb12", "2026121421+deb12"],
            "jellyfin-web": ["12.4+deb12", "2026120716+deb12", "2026121421+deb12"],
        }
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env, arch="arm64")
            res = self._run_jellyfin_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "date"},
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            sources = (env.root / "etc/apt/sources.list.d/jellyfin.sources").read_text(encoding="utf-8")
            self.assertIn("Components: main unstable\n", sources)
            self.assertIn("Architectures: arm64\n", sources)
            self.assertEqual(
                (env.root / "var/lib/jellyfin/.af-version").read_text(encoding="utf-8").strip(),
                "2026121421+deb12",
            )

    def test_channel_switch_nightly_to_stable_restores_main_and_allows_downgrade(self):
        repo = {
            "jellyfin": ["2026121421+deb12", "12.4+deb12"],
            "jellyfin-server": ["2026121421+deb12", "12.4+deb12"],
            "jellyfin-web": ["2026121421+deb12", "12.4+deb12"],
        }
        installed = {
            "jellyfin": "2026121421+deb12",
            "jellyfin-server": "2026121421+deb12",
            "jellyfin-web": "2026121421+deb12",
        }
        with SyntheticAptEnvironment(repo, installed=installed) as env:
            self._configure_env(env)
            receipt = env.root / "var/lib/jellyfin/.af-version"
            receipt.write_text("2026121421+deb12\n", encoding="utf-8")
            (env.root / "etc/apt/sources.list.d/jellyfin.sources").write_text(
                "Types: deb\nURIs: https://repo.jellyfin.org/debian\nSuites: bookworm\nComponents: main unstable\n",
                encoding="utf-8",
            )

            blocked = self._run_jellyfin_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_TARGET_VERSION": "12.4+deb12",
                    "AF_VERSION_SCHEME": "date",
                },
            )
            self.assertNotEqual(blocked.returncode, 0)
            self.assertEqual(receipt.read_text(encoding="utf-8").strip(), "2026121421+deb12")

            switched = self._run_jellyfin_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_TARGET_VERSION": "12.4+deb12",
                    "AF_VERSION_SCHEME": "date",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
            sources = (env.root / "etc/apt/sources.list.d/jellyfin.sources").read_text(encoding="utf-8")
            self.assertIn("Components: main\n", sources)
            self.assertNotIn("unstable", sources)
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            prereq_cmd = [c for c in install_cmds if "curl" in c][-1]
            jf_cmd = [c for c in install_cmds if any(a.startswith("jellyfin=") for a in c)][-1]
            self.assertNotIn("--allow-downgrades", prereq_cmd)
            self.assertIn("--allow-downgrades", jf_cmd)
            self.assertIn("jellyfin=12.4+deb12", jf_cmd)
            self.assertIn("jellyfin-server=12.4+deb12", jf_cmd)
            self.assertIn("jellyfin-web=12.4+deb12", jf_cmd)
            self.assertEqual(receipt.read_text(encoding="utf-8").strip(), "12.4+deb12")

    def test_remover_restores_main_component_when_silo_is_installed(self):
        repo = {"jellyfin": ["2026121421+deb12"]}
        with SyntheticAptEnvironment(repo, installed={"jellyfin": "2026121421+deb12"}) as env:
            self._configure_env(env)
            sources_path = env.root / "etc/apt/sources.list.d/jellyfin.sources"
            sources_path.write_text(
                "Types: deb\nURIs: https://repo.jellyfin.org/debian\nSuites: bookworm\nComponents: main unstable\n",
                encoding="utf-8",
            )
            (env.root / "install/.silo.lock").write_text("installed\n", encoding="utf-8")
            res = self._run_jellyfin_remove(env)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue(sources_path.exists())
            updated = sources_path.read_text(encoding="utf-8")
            self.assertIn("Components: main\n", updated)
            self.assertNotIn("unstable", updated)

            # Without .silo.lock, remover deletes the source file entirely.
            (env.root / "install/.silo.lock").unlink()
            res2 = self._run_jellyfin_remove(env)
            self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
            self.assertFalse(sources_path.exists())

    def test_remover_operates_strictly_inside_synthetic_root(self):
        repo = {"jellyfin": ["2026121421+deb12"]}
        with SyntheticAptEnvironment(repo, installed={"jellyfin": "2026121421+deb12"}) as env:
            self._configure_env(env)
            cache_file = env.root / "var/cache/jellyfin/cache.dat"
            log_file = env.root / "var/log/jellyfin/jellyfin.log"
            share_file = env.root / "usr/share/jellyfin/web.bin"
            legacy_lock = env.root / "etc/Swizzin/.jellyfin.lock"
            backup_file = env.root / "var/backups/aetherflow-jellyfin.abc123/marker"
            lib_file = env.root / "var/lib/jellyfin/library.db"
            for path in (cache_file, log_file, share_file, legacy_lock, backup_file, lib_file):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("synthetic\n", encoding="utf-8")
            (env.root / "install/.jellyfin.lock").write_text("installed\n", encoding="utf-8")

            res = self._run_jellyfin_remove(env)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((env.root / "var/cache/jellyfin").exists())
            self.assertFalse((env.root / "var/log/jellyfin").exists())
            self.assertFalse((env.root / "usr/share/jellyfin").exists())
            self.assertFalse(legacy_lock.exists())
            self.assertTrue(lib_file.exists())
            self.assertTrue(backup_file.exists())

            # With DELETE_DATA=true, synthetic data and backup dirs are also purged.
            res_purge = self._run_jellyfin_remove(env, extra_env={"DELETE_DATA": "true"})
            self.assertEqual(res_purge.returncode, 0, res_purge.stdout + res_purge.stderr)
            self.assertFalse((env.root / "var/lib/jellyfin").exists())
            self.assertFalse((env.root / "etc/jellyfin").exists())
            self.assertFalse((env.root / "var/backups/aetherflow-jellyfin.abc123").exists())

    def test_fail_closed_on_armhf_bad_channel_bad_version_missing_key_digest_and_stable_fallback(self):
        repo = {
            "jellyfin": ["12.4+deb12"],
            "jellyfin-server": ["12.4+deb12"],
            "jellyfin-web": ["12.4+deb12"],
        }
        with SyntheticAptEnvironment(repo) as env:
            # 1. armhf rejected on nightly before modifying sources
            self._configure_env(env, arch="armhf")
            res_arch = self._run_jellyfin_install(env, extra_env={"AF_UPDATE_CHANNEL": "nightly"})
            self.assertNotEqual(res_arch.returncode, 0)
            self.assertIn("amd64 and arm64", res_arch.stderr)
            self.assertFalse((env.root / "etc/apt/sources.list.d/jellyfin.sources").exists())

            # 2. Invalid channel rejected
            self._configure_env(env, arch="amd64")
            res_chan = self._run_jellyfin_install(env, extra_env={"AF_UPDATE_CHANNEL": "beta"})
            self.assertNotEqual(res_chan.returncode, 0)
            self.assertIn("Invalid AF_UPDATE_CHANNEL", res_chan.stderr)

            # 3. Bad AF_TARGET_VERSION rejected
            res_ver = self._run_jellyfin_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_TARGET_VERSION": "2026121421;evil"},
            )
            self.assertNotEqual(res_ver.returncode, 0)

            # 4. Nightly without AF_TARGET_VERSION refuses silent fallback to stable 12.4+deb12
            res_fallback = self._run_jellyfin_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "date"},
            )
            self.assertNotEqual(res_fallback.returncode, 0)
            self.assertIn("not resolved", res_fallback.stderr)

            # 5. Tampered signing key fails SHA-256 verification fail-closed
            env.write_executable(
                env.bin_dir / "curl",
                """#!/usr/bin/env python3
import sys
from pathlib import Path
args = sys.argv[1:]
if "-o" in args:
    Path(args[args.index("-o") + 1]).write_bytes(b"tampered-jellyfin-key")
    sys.exit(0)
sys.exit(1)
""",
            )
            res_key = self._run_jellyfin_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "nightly",
                    "AF_TARGET_VERSION": "2026121421+deb12",
                },
                use_real_key_helper=True,
            )
            self.assertNotEqual(res_key.returncode, 0)
            self.assertFalse((env.root / "var/lib/jellyfin/.af-version").exists())

    def _fresh_data_recorder_stub(self, root: Path) -> str:
        log_path = root / "fresh.log"
        sim = (
            f'mkdir -p "{root}/var/lib/jellyfin/data" "{root}/etc/jellyfin"; '
            f': > "{root}/var/lib/jellyfin/data/jellyfin.db"; '
            f'printf "<ServerConfiguration><IsStartupWizardCompleted>true</IsStartupWizardCompleted></ServerConfiguration>\\n" > "{root}/etc/jellyfin/system.xml"'
        )
        return (
            "seed_jellyfin_master_user() {\n"
            f'    printf "%s %s\\n" "${{AF_SEED_FRESH_DATA:-unset}}" "${{AF_PACKAGE_ACTION:-?}}" >> "{log_path}"\n'
            f'    if [[ -e "{log_path}.fail-next" ]]; then rm -f "{log_path}.fail-next"; {sim}; return 1; fi\n'
            "}\n"
        )

    def test_fresh_data_flag_across_lifecycle(self):
        repo = {
            "jellyfin": ["12.2+deb12", "12.4+deb12"],
            "jellyfin-server": ["12.2+deb12", "12.4+deb12"],
            "jellyfin-web": ["12.2+deb12", "12.4+deb12"],
        }
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            r = env.root
            stub = self._fresh_data_recorder_stub(r)

            # 1. fresh install -> 1
            res = self._run_jellyfin_install(env, {"AF_PACKAGE_ACTION": "install"}, seed_stub=stub)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            # Simulate Jellyfin creating its data dir and system.xml on first start.
            (r / "var/lib/jellyfin/data").mkdir(parents=True, exist_ok=True)
            (r / "var/lib/jellyfin/data/jellyfin.db").write_text("", encoding="utf-8")
            (r / "etc/jellyfin/system.xml").write_text("<ServerConfiguration/>\n", encoding="utf-8")

            # 2. update -> 0; 3. reinstall -> 0
            res = self._run_jellyfin_install(env, {"AF_PACKAGE_ACTION": "update", "AF_KEEP_EXISTING_SECRETS": "1"}, seed_stub=stub)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            res = self._run_jellyfin_install(env, {"AF_PACKAGE_ACTION": "reinstall", "AF_KEEP_EXISTING_SECRETS": "1"}, seed_stub=stub)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            # 4. only one marker present at a time -> 0 (kills && -> || mutation)
            (r / "etc/jellyfin/system.xml").unlink()
            res = self._run_jellyfin_install(env, {"AF_PACKAGE_ACTION": "update"}, seed_stub=stub)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            (r / "etc/jellyfin/system.xml").write_text("<ServerConfiguration/>\n", encoding="utf-8")
            (r / "var/lib/jellyfin/data/jellyfin.db").unlink()
            (r / "var/lib/jellyfin/data").rmdir()
            res = self._run_jellyfin_install(env, {"AF_PACKAGE_ACTION": "update"}, seed_stub=stub)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            (r / "var/lib/jellyfin/data").mkdir()

            # 5. ordinary remove keeps data -> reinstall-after-remove -> 0
            res = self._run_jellyfin_remove(env, {"DELETE_DATA": "false"})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertTrue((r / "var/lib/jellyfin/data").is_dir())
            res = self._run_jellyfin_install(env, {"AF_PACKAGE_ACTION": "install"}, seed_stub=stub)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            # 6. purge removes data -> install after purge -> 1
            res = self._run_jellyfin_remove(env, {"DELETE_DATA": "true"})
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((r / "var/lib/jellyfin").exists())
            self.assertFalse((r / "etc/jellyfin").exists())
            res = self._run_jellyfin_install(env, {"AF_PACKAGE_ACTION": "install"}, seed_stub=stub)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            flags = [line.split()[0] for line in (r / "fresh.log").read_text(encoding="utf-8").splitlines()]
            self.assertEqual(flags, ["1", "0", "0", "0", "0", "0", "1"])

    def test_refused_fresh_install_rolls_back_so_retry_is_fresh(self):
        repo = {
            "jellyfin": ["12.2+deb12", "12.4+deb12"],
            "jellyfin-server": ["12.2+deb12", "12.4+deb12"],
            "jellyfin-web": ["12.2+deb12", "12.4+deb12"],
        }
        with SyntheticAptEnvironment(repo) as env:
            r = env.root
            (r / "etc/os-release").write_text('ID=debian\nVERSION_CODENAME=bookworm\nVERSION_ID="12"\n', encoding="utf-8")
            env.write_executable(
                env.bin_dir / "dpkg",
                '#!/usr/bin/env python3\nimport os, subprocess, sys\n'
                'if len(sys.argv) >= 2 and sys.argv[1] == "--print-architecture":\n'
                '    print("amd64"); sys.exit(0)\n'
                'if os.path.exists("/usr/bin/dpkg"):\n'
                '    sys.exit(subprocess.run(["/usr/bin/dpkg", *sys.argv[1:]]).returncode)\n'
                'sys.exit(0)\n',
            )
            stub = self._fresh_data_recorder_stub(r)
            (r / "fresh.log.fail-next").write_text("", encoding="utf-8")
            res1 = self._run_jellyfin_install(env, {"AF_PACKAGE_ACTION": "install"}, seed_stub=stub)
            self.assertNotEqual(res1.returncode, 0)
            self.assertFalse((r / "var/lib/jellyfin/data").exists())
            self.assertFalse((r / "etc/jellyfin/system.xml").exists())

            res2 = self._run_jellyfin_install(env, {"AF_PACKAGE_ACTION": "install"}, seed_stub=stub)
            self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
            flags = [line.split()[0] for line in (r / "fresh.log").read_text(encoding="utf-8").splitlines()]
            self.assertEqual(flags, ["1", "1"])


if __name__ == "__main__":
    unittest.main()
