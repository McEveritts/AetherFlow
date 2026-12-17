"""Update-channel (Stable / Nightly) installer and remover tests for Jellyfin."""

import hashlib
import os
import subprocess
import unittest
from pathlib import Path

from tests.installer_test_helpers import ROOT, replace_paths_once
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

    def _run_jellyfin_install(self, env, extra_env=None, use_real_key_helper=False):
        raw = (ROOT / "packages/package/install/installpackage-jellyfin").read_text(encoding="utf-8")
        rebased = env.rebase(raw).replace("/etc/os-release", f"{env.root}/etc/os-release")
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
            "seed_jellyfin_master_user() { :; }\n"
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
            timeout=25,
        )

    def _run_jellyfin_remove(self, env, extra_env=None):
        raw = REMOVE_JELLYFIN.read_text(encoding="utf-8")
        rebased = env.rebase(raw)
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


if __name__ == "__main__":
    unittest.main()
