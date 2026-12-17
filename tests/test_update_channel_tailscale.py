"""Update-channel (Stable / Nightly) installer tests for Tailscale."""

import hashlib
import json
import subprocess
import unittest
from pathlib import Path

from tests.installer_test_helpers import ROOT
from tests.test_apt_exact_versions import SyntheticAptEnvironment


class TailscaleUpdateChannelTests(unittest.TestCase):
    KEY_BYTES = b"synthetic-tailscale-noarmor-gpg-key-bytes"
    KEY_SHA256 = hashlib.sha256(KEY_BYTES).hexdigest()

    def _configure_env(self, env: SyntheticAptEnvironment, key_bytes=None):
        payload = self.KEY_BYTES if key_bytes is None else key_bytes
        (env.root / "etc/os-release").write_text(
            'ID=debian\nVERSION_CODENAME=bookworm\nVERSION_ID="12"\n',
            encoding="utf-8",
        )
        (env.root / "etc/sysctl.d").mkdir(parents=True, exist_ok=True)
        (env.root / "var/lib/tailscale").mkdir(parents=True, exist_ok=True)
        (env.root / "etc/tailscale").mkdir(parents=True, exist_ok=True)
        (env.root / "etc/default").mkdir(parents=True, exist_ok=True)
        (env.root / "key-fixture.bin").write_bytes(payload)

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
    out.write_bytes(Path("{env.root}/key-fixture.bin").read_bytes())
    sys.exit(0)
sys.exit(0)
""",
        )
        env.write_executable(
            env.bin_dir / "sysctl",
            """#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
with Path(os.environ["AF_SYNTH_LOG"]).open("a") as fh:
    fh.write(json.dumps(["sysctl", *sys.argv[1:]]) + "\\n")
sys.exit(0)
""",
        )
        env.write_executable(
            env.bin_dir / "tailscale",
            """#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
with Path(os.environ["AF_SYNTH_LOG"]).open("a") as fh:
    fh.write(json.dumps(["tailscale", *sys.argv[1:]]) + "\\n")
sys.exit(0)
""",
        )

    def _run_tailscale_install(self, env, extra_env=None):
        raw = (ROOT / "packages/package/install/installpackage-tailscale").read_text(encoding="utf-8")
        rebased = env.rebase(raw)
        for prefix in (
            "/etc/os-release",
            "/etc/sysctl.d",
            "/etc/tailscale",
            "/etc/default/tailscaled",
            "/var/lib/tailscale",
            "/usr/bin/tailscale",
            "/usr/sbin/tailscaled",
            "/usr/share/tailscale",
            "/opt/AdGuardHome",
        ):
            rebased = rebased.replace(prefix, f"{env.root}{prefix}")
        script_path = env.root / "packages/package/install/installpackage-tailscale"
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

    def test_stable_behaviour_unchanged_and_disables_auto_update(self):
        repo = {"tailscale": ["1.106.5", "1.106.6"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            res = self._run_tailscale_install(env)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            apt_list = (env.root / "etc/apt/sources.list.d/tailscale.list").read_text(encoding="utf-8")
            self.assertIn("https://pkgs.tailscale.com/stable/debian bookworm main", apt_list)
            self.assertNotIn("/unstable/", apt_list)
            curl_cmds = [c for c in env.commands() if c and c[0] == "curl"]
            self.assertTrue(any("pkgs.tailscale.com/stable/debian/bookworm.noarmor.gpg" in " ".join(c) for c in curl_cmds))
            ts_cmds = [c for c in env.commands() if c and c[0] == "tailscale"]
            self.assertIn(["tailscale", "set", "--auto-update=false"], ts_cmds)
            self.assertEqual(
                (env.root / "var/lib/tailscale/.af-version").read_text(encoding="utf-8").strip(),
                "1.106.6",
            )

    def test_nightly_with_target_version(self):
        repo = {"tailscale": ["1.107.81", "1.107.93"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            res = self._run_tailscale_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "nightly",
                    "AF_TARGET_VERSION": "1.107.81",
                    "AF_VERSION_SCHEME": "debian",
                },
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            apt_list = (env.root / "etc/apt/sources.list.d/tailscale.list").read_text(encoding="utf-8")
            self.assertIn("https://pkgs.tailscale.com/unstable/debian bookworm main", apt_list)
            curl_cmds = [c for c in env.commands() if c and c[0] == "curl"]
            self.assertTrue(any("pkgs.tailscale.com/unstable/debian/bookworm.noarmor.gpg" in " ".join(c) for c in curl_cmds))
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            self.assertIn("tailscale=1.107.81", install_cmds[-1])
            ts_cmds = [c for c in env.commands() if c and c[0] == "tailscale"]
            self.assertIn(["tailscale", "set", "--auto-update=false"], ts_cmds)
            self.assertEqual(
                (env.root / "var/lib/tailscale/.af-version").read_text(encoding="utf-8").strip(),
                "1.107.81",
            )

    def test_nightly_without_target_version_installs_newest_unstable(self):
        repo = {"tailscale": ["1.107.81", "1.107.93"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            res = self._run_tailscale_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "debian"},
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(
                (env.root / "var/lib/tailscale/.af-version").read_text(encoding="utf-8").strip(),
                "1.107.93",
            )

    def test_channel_switch_nightly_to_stable_restores_source_and_allows_downgrade(self):
        repo = {"tailscale": ["1.107.93", "1.106.6"]}
        with SyntheticAptEnvironment(repo, installed={"tailscale": "1.107.93"}) as env:
            self._configure_env(env)
            receipt = env.root / "var/lib/tailscale/.af-version"
            receipt.write_text("1.107.93\n", encoding="utf-8")
            (env.root / "etc/apt/sources.list.d/tailscale.list").write_text(
                "deb [signed-by=/etc/apt/keyrings/tailscale-archive-keyring.gpg] https://pkgs.tailscale.com/unstable/debian bookworm main\n",
                encoding="utf-8",
            )

            blocked = self._run_tailscale_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_TARGET_VERSION": "1.106.6",
                    "AF_VERSION_SCHEME": "debian",
                },
            )
            self.assertNotEqual(blocked.returncode, 0)
            self.assertEqual(receipt.read_text(encoding="utf-8").strip(), "1.107.93")

            switched = self._run_tailscale_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_TARGET_VERSION": "1.106.6",
                    "AF_VERSION_SCHEME": "debian",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(switched.returncode, 0, switched.stdout + switched.stderr)
            apt_list = (env.root / "etc/apt/sources.list.d/tailscale.list").read_text(encoding="utf-8")
            self.assertIn("https://pkgs.tailscale.com/stable/debian bookworm main", apt_list)
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            self.assertIn("--allow-downgrades", install_cmds[-1])
            self.assertIn("tailscale=1.106.6", install_cmds[-1])
            self.assertEqual(receipt.read_text(encoding="utf-8").strip(), "1.106.6")

    def test_fail_closed_on_tampered_key_digest_bad_version_and_invalid_channel(self):
        repo = {"tailscale": ["1.107.93"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env, key_bytes=b"tampered-tailscale-key")
            res_key = self._run_tailscale_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "nightly",
                    "AF_TARGET_VERSION": "1.107.93",
                    "AF_TRUSTED_KEY_SHA256": self.KEY_SHA256,
                },
            )
            self.assertNotEqual(res_key.returncode, 0)
            self.assertFalse((env.root / "var/lib/tailscale/.af-version").exists())

            self._configure_env(env)
            res_ver = self._run_tailscale_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_TARGET_VERSION": "1.107.93;id"},
            )
            self.assertNotEqual(res_ver.returncode, 0)

            res_chan = self._run_tailscale_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "edge"},
            )
            self.assertNotEqual(res_chan.returncode, 0)
            self.assertIn("Invalid AF_UPDATE_CHANNEL", res_chan.stderr)


if __name__ == "__main__":
    unittest.main()
