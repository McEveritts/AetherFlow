"""Update-channel (Stable / Nightly) installer and remover tests for Netdata."""

import hashlib
import subprocess
import unittest
from pathlib import Path

from tests.installer_test_helpers import ROOT
from tests.test_apt_exact_versions import SyntheticAptEnvironment

REMOVE_NETDATA = ROOT / "packages/package/remove/removepackage-netdata"


class NetdataUpdateChannelTests(unittest.TestCase):
    KEY_BYTES = b"-----BEGIN PGP PUBLIC KEY BLOCK-----\nsynthetic-netdata-key\n-----END PGP PUBLIC KEY BLOCK-----\n"
    KEY_SHA256 = hashlib.sha256(KEY_BYTES).hexdigest()

    def _configure_env(
        self,
        env: SyntheticAptEnvironment,
        distro="debian",
        codename="bookworm",
        key_bytes=None,
        netdata_cli_version="netdata v2.13.0-573-nightly",
    ):
        payload = self.KEY_BYTES if key_bytes is None else key_bytes
        (env.root / "etc/os-release").write_text(
            f'ID={distro}\nVERSION_CODENAME={codename}\n',
            encoding="utf-8",
        )
        (env.root / "etc/apt/preferences.d").mkdir(parents=True, exist_ok=True)
        (env.root / "usr/share/keyrings").mkdir(parents=True, exist_ok=True)
        (env.root / "etc/netdata/netdata.conf").write_text(
            "[web]\n\tdefault port = 19999\n\tbind to = 127.0.0.1\n",
            encoding="utf-8",
        )
        (env.root / "key-fixture.asc").write_bytes(payload)

        env.write_executable(
            env.root / "usr/sbin/netdata",
            f"#!/bin/bash\nprintf '%s\\n' '{netdata_cli_version}'\n",
        )
        env.write_executable(
            env.root / "usr/libexec/netdata/netdata-updater.sh",
            """#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
with Path(os.environ["AF_SYNTH_LOG"]).open("a") as fh:
    fh.write(json.dumps(["netdata-updater.sh", *sys.argv[1:]]) + "\\n")
sys.exit(0)
""",
        )
        env.write_executable(
            env.bin_dir / "curl",
            f"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
with Path(os.environ["AF_SYNTH_LOG"]).open("a") as fh:
    fh.write(json.dumps(["curl", *args]) + "\\n")
if "-o" in args:
    out = Path(args[args.index("-o") + 1])
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(Path("{env.root}/key-fixture.asc").read_bytes())
    sys.exit(0)
sys.exit(0)
""",
        )
        env.write_executable(
            env.bin_dir / "gpg",
            """#!/usr/bin/env python3
import sys
from pathlib import Path
args = sys.argv[1:]
if "-o" in args:
    out = Path(args[args.index("-o") + 1])
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(b"dearmored-gpg-key")
sys.exit(0)
""",
        )

    def _run_netdata_install(self, env, extra_env=None):
        raw = (ROOT / "packages/package/install/installpackage-netdata").read_text(encoding="utf-8")
        rebased = env.rebase(raw)
        for prefix in ("/etc/os-release", "/etc/apt/preferences.d"):
            rebased = rebased.replace(prefix, f"{env.root}{prefix}")
        script_path = env.root / "packages/package/install/installpackage-netdata"
        script_path.parent.mkdir(parents=True, exist_ok=True)
        inject = "require_root() { :; }\nwait_for_service_ready() { :; }\n"
        rebased = rebased.replace("\nrequire_root\n", "\n" + inject + "\nrequire_root\n", 1)
        script_path.write_text(rebased, encoding="utf-8")
        script_path.chmod(0o755)
        merged_env = {"AF_TRUSTED_KEY_SHA256": self.KEY_SHA256}
        if extra_env:
            merged_env.update(extra_env)
        return subprocess.run(
            ["bash", str(script_path)],
            env=env.env(merged_env),
            text=True,
            capture_output=True,
            timeout=25,
        )

    def _run_netdata_remove(self, env, extra_env=None):
        raw = REMOVE_NETDATA.read_text(encoding="utf-8")
        rebased = env.rebase(raw)
        for prefix in ("/etc/apt/preferences.d", "/usr/share/keyrings", "/var/cache/netdata", "/var/log/netdata"):
            rebased = rebased.replace(prefix, f"{env.root}{prefix}")
        script_path = env.root / "packages/package/remove/removepackage-netdata"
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

    def test_stable_behaviour_unchanged_and_disables_auto_updater(self):
        repo = {"netdata": ["2.12.3", "2.13.0"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env, netdata_cli_version="netdata v2.13.0")
            res = self._run_netdata_install(env)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((env.root / "etc/apt/sources.list.d/netdata.sources").exists())
            self.assertFalse((env.root / "etc/apt/preferences.d/aetherflow-netdata.pref").exists())
            updater_cmds = [c for c in env.commands() if c and c[0] == "netdata-updater.sh"]
            self.assertIn(["netdata-updater.sh", "--disable-auto-updates"], updater_cmds)
            self.assertEqual(
                (env.root / "etc/netdata/.af-version").read_text(encoding="utf-8").strip(),
                "2.13.0",
            )

    def test_nightly_with_target_version_configures_edge_flat_repo_and_pins(self):
        repo = {"netdata": ["2.13.0.531.nightly", "2.13.0.573.nightly"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            res = self._run_netdata_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "nightly",
                    "AF_TARGET_VERSION": "2.13.0.531.nightly",
                    "AF_VERSION_SCHEME": "debian",
                },
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            sources = (env.root / "etc/apt/sources.list.d/netdata.sources").read_text(encoding="utf-8")
            self.assertIn("URIs: https://repository.netdata.cloud/repos/edge/debian/\n", sources)
            self.assertIn("Suites: bookworm/\n", sources)
            self.assertIn("Signed-By:", sources)
            pref = (env.root / "etc/apt/preferences.d/aetherflow-netdata.pref").read_text(encoding="utf-8")
            self.assertIn('Pin: origin "repository.netdata.cloud"', pref)
            self.assertIn("Pin-Priority: 1000", pref)
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            self.assertIn("netdata=2.13.0.531.nightly", install_cmds[-1])
            updater_cmds = [c for c in env.commands() if c and c[0] == "netdata-updater.sh"]
            self.assertIn(["netdata-updater.sh", "--disable-auto-updates"], updater_cmds)
            self.assertEqual(
                (env.root / "etc/netdata/.af-version").read_text(encoding="utf-8").strip(),
                "2.13.0.531.nightly",
            )

    def test_nightly_without_target_version_records_dotted_apt_receipt(self):
        repo = {"netdata": ["2.13.0.531.nightly", "2.13.0.573.nightly"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env, distro="ubuntu", codename="noble", netdata_cli_version="netdata v2.13.0-573-nightly")
            res = self._run_netdata_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "debian"},
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            sources = (env.root / "etc/apt/sources.list.d/netdata.sources").read_text(encoding="utf-8")
            self.assertIn("URIs: https://repository.netdata.cloud/repos/edge/ubuntu/\n", sources)
            self.assertIn("Suites: noble/\n", sources)
            # Receipt must match APT dotted version, not hyphenated `netdata -v`.
            self.assertEqual(
                (env.root / "etc/netdata/.af-version").read_text(encoding="utf-8").strip(),
                "2.13.0.573.nightly",
            )

    def test_channel_switch_nightly_to_stable_removes_edge_source_and_allows_downgrade(self):
        repo = {"netdata": ["2.13.0.573.nightly", "2.13.0"]}
        with SyntheticAptEnvironment(repo, installed={"netdata": "2.13.0.573.nightly"}) as env:
            self._configure_env(env, netdata_cli_version="netdata v2.13.0")
            receipt = env.root / "etc/netdata/.af-version"
            receipt.write_text("2.13.0.573.nightly\n", encoding="utf-8")
            sources = env.root / "etc/apt/sources.list.d/netdata.sources"
            pref = env.root / "etc/apt/preferences.d/aetherflow-netdata.pref"
            keyring = env.root / "etc/apt/keyrings/netdata.gpg"
            sources.write_text("Types: deb\n", encoding="utf-8")
            pref.write_text("Package: *\n", encoding="utf-8")
            keyring.write_bytes(b"key")

            blocked = self._run_netdata_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_TARGET_VERSION": "2.13.0",
                    "AF_VERSION_SCHEME": "debian",
                },
            )
            self.assertNotEqual(blocked.returncode, 0)
            self.assertEqual(receipt.read_text(encoding="utf-8").strip(), "2.13.0.573.nightly")

            switched = self._run_netdata_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_TARGET_VERSION": "2.13.0",
                    "AF_VERSION_SCHEME": "debian",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
            self.assertFalse(sources.exists())
            self.assertFalse(pref.exists())
            self.assertFalse(keyring.exists())
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            self.assertIn("--allow-downgrades", install_cmds[-1])
            self.assertIn("netdata=2.13.0", install_cmds[-1])
            self.assertEqual(receipt.read_text(encoding="utf-8").strip(), "2.13.0")

    def test_remover_cleans_up_nightly_sources_and_pin_file(self):
        with SyntheticAptEnvironment({"netdata": ["2.13.0.573.nightly"]}) as env:
            self._configure_env(env)
            sources = env.root / "etc/apt/sources.list.d/netdata.sources"
            edge_sources = env.root / "etc/apt/sources.list.d/netdata-edge.sources"
            pref = env.root / "etc/apt/preferences.d/aetherflow-netdata.pref"
            keyring = env.root / "etc/apt/keyrings/netdata.gpg"
            receipt = env.root / "etc/netdata/.af-version"
            for f in (sources, edge_sources, pref, keyring, receipt):
                f.parent.mkdir(parents=True, exist_ok=True)
                f.write_text("data\n", encoding="utf-8")

            res = self._run_netdata_remove(env)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            for f in (sources, edge_sources, pref, keyring, receipt):
                self.assertFalse(f.exists(), f"{f} should be removed")

    def test_fail_closed_on_bullseye_tampered_key_bad_version_and_non_nightly_candidate(self):
        repo = {"netdata": ["1.37.1-2"]}
        with SyntheticAptEnvironment(repo) as env:
            # 1. Debian bullseye rejected on nightly
            self._configure_env(env, distro="debian", codename="bullseye")
            res_bul = self._run_netdata_install(env, extra_env={"AF_UPDATE_CHANNEL": "nightly"})
            self.assertNotEqual(res_bul.returncode, 0)
            self.assertIn("bullseye", res_bul.stderr)
            self.assertFalse((env.root / "etc/apt/sources.list.d/netdata.sources").exists())

            # 2. Tampered signing key digest rejected fail-closed
            self._configure_env(env, distro="debian", codename="bookworm", key_bytes=b"tampered-key")
            res_key = self._run_netdata_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_TRUSTED_KEY_SHA256": self.KEY_SHA256},
            )
            self.assertNotEqual(res_key.returncode, 0)
            self.assertFalse((env.root / "etc/netdata/.af-version").exists())

            # 3. Nightly without AF_TARGET_VERSION refuses non-nightly distro candidate
            self._configure_env(env, distro="debian", codename="bookworm")
            res_non_nightly = self._run_netdata_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "debian"},
            )
            self.assertNotEqual(res_non_nightly.returncode, 0)
            self.assertIn("not resolved", res_non_nightly.stderr)

            # 4. Bad version and invalid channel fail closed
            res_bad_ver = self._run_netdata_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_TARGET_VERSION": "2.13.0;evil"},
            )
            self.assertNotEqual(res_bad_ver.returncode, 0)

            res_bad_chan = self._run_netdata_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "beta"},
            )
            self.assertNotEqual(res_bad_chan.returncode, 0)
            self.assertIn("Invalid AF_UPDATE_CHANNEL", res_bad_chan.stderr)


if __name__ == "__main__":
    unittest.main()
