"""Update-channel (Stable / Nightly) installer tests for Grafana."""

import hashlib
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from tests.installer_test_helpers import ROOT
from tests.test_apt_exact_versions import SyntheticAptEnvironment


@unittest.skipUnless(shutil.which("dpkg-deb"), "dpkg-deb is required")
class GrafanaUpdateChannelTests(unittest.TestCase):
    def _build_grafana_deb(self, dest: Path, version: str, arch="amd64", pkg_name="grafana") -> bytes:
        with tempfile.TemporaryDirectory(prefix="af-grafana-deb-") as td:
            stage = Path(td) / "pkg"
            (stage / "DEBIAN").mkdir(parents=True)
            (stage / "usr/sbin").mkdir(parents=True)
            (stage / "DEBIAN/control").write_text(
                f"Package: {pkg_name}\n"
                f"Version: {version}\n"
                f"Architecture: {arch}\n"
                "Maintainer: Test <test@example.invalid>\n"
                "Description: Synthetic Grafana test package\n",
                encoding="utf-8",
            )
            (stage / "usr/sbin/grafana-server").write_text("#!/bin/bash\nexit 0\n", encoding="utf-8")
            (stage / "usr/sbin/grafana-server").chmod(0o755)
            subprocess.run(["dpkg-deb", "--build", str(stage), str(dest)], check=True, capture_output=True)
            return dest.read_bytes()

    def _configure_env(
        self,
        env: SyntheticAptEnvironment,
        *,
        arch="amd64",
        omit_sha256=False,
        tamper_deb=False,
        untrusted_url=False,
    ):
        (env.root / "etc/grafana").mkdir(parents=True, exist_ok=True)
        (env.root / "etc/grafana/grafana.ini").write_text(
            "[server]\n;http_port = 3000\n[security]\n;admin_user = admin\n;admin_password = admin\n[analytics]\n;check_for_updates = true\n",
            encoding="utf-8",
        )
        http_dir = env.root / "http"
        http_dir.mkdir(parents=True, exist_ok=True)

        deb_old = http_dir / "grafana_13.4.0-49682211801_amd64.deb"
        deb_new = http_dir / "grafana_13.4.0-49939552719_amd64.deb"
        old_bytes = self._build_grafana_deb(deb_old, "13.4.0-49682211801")
        new_bytes = self._build_grafana_deb(deb_new, "13.4.0-49939552719")
        old_sha = hashlib.sha256(old_bytes).hexdigest()
        new_sha = hashlib.sha256(new_bytes).hexdigest()
        if tamper_deb:
            deb_new.write_bytes(new_bytes + b"TAMPERED")

        # Intentionally place older nightly first to prove SemVer selection picks newest.
        versions_payload = {
            "items": [
                {"version": "13.4.0", "releaseDate": "2026-12-08T13:30:41.000Z", "channels": {"stable": True, "nightly": False}},
                {"version": "13.4.0-49682211801", "releaseDate": "2026-12-16T02:13:24.000Z", "channels": {"stable": False, "nightly": True}},
                {"version": "13.4.0-49939552719", "releaseDate": "2026-12-17T02:11:50.000Z", "channels": {"stable": False, "nightly": True}},
            ]
        }
        (http_dir / "versions.json").write_text(json.dumps(versions_payload), encoding="utf-8")

        url_old = "https://dl.grafana.com/grafana/release/13.4.0-49682211801/grafana_13.4.0-49682211801_linux_amd64.deb"
        url_new = (
            "https://evil.example/grafana.deb"
            if untrusted_url
            else "https://dl.grafana.com/grafana/release/13.4.0-49939552719/grafana_13.4.0-49939552719_linux_amd64.deb"
        )
        pkg_old = {"items": [{"os": "deb", "arch": "amd64", "url": url_old, "sha256": "" if omit_sha256 else old_sha}]}
        pkg_new = {"items": [{"os": "deb", "arch": "amd64", "url": url_new, "sha256": "" if omit_sha256 else new_sha}]}
        (http_dir / "packages-old.json").write_text(json.dumps(pkg_old), encoding="utf-8")
        (http_dir / "packages-new.json").write_text(json.dumps(pkg_new), encoding="utf-8")

        url_map = {
            "https://grafana.com/api/grafana/versions": str(http_dir / "versions.json"),
            "https://grafana.com/api/grafana/versions/13.4.0-49682211801/packages": str(http_dir / "packages-old.json"),
            "https://grafana.com/api/grafana/versions/13.4.0-49939552719/packages": str(http_dir / "packages-new.json"),
            url_old: str(deb_old),
            url_new: str(deb_new),
        }
        (env.root / "url-map.json").write_text(json.dumps(url_map), encoding="utf-8")

        env.write_executable(
            env.bin_dir / "curl",
            f"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
url_map = json.loads(Path("{env.root}/url-map.json").read_text())
url = next((a for a in reversed(args) if a.startswith("http://") or a.startswith("https://")), "")
with Path(os.environ["AF_SYNTH_LOG"]).open("a") as fh:
    fh.write(json.dumps(["curl", *args]) + "\\n")
if "127.0.0.1" in url or "localhost" in url:
    if "-w" in args:
        sys.stdout.write("200")
    sys.exit(0)
if url not in url_map:
    sys.stderr.write(f"404 for {{url}}\\n")
    sys.exit(22)
data = Path(url_map[url]).read_bytes()
if "-o" in args:
    out = Path(args[args.index("-o") + 1])
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(data)
else:
    sys.stdout.buffer.write(data)
sys.exit(0)
""",
        )

        # Synthetic dpkg supporting --print-architecture, --compare-versions, and -i <local.deb>
        env.write_executable(
            env.bin_dir / "dpkg",
            f"""#!/usr/bin/env python3
import json, os, subprocess, sys
from pathlib import Path

args = sys.argv[1:]
if args and args[0] == "--print-architecture":
    print("{arch}")
    sys.exit(0)
if args and args[0] == "-i" and len(args) >= 2:
    deb = args[1]
    pkg = subprocess.check_output(["dpkg-deb", "-f", deb, "Package"], text=True).strip()
    ver = subprocess.check_output(["dpkg-deb", "-f", deb, "Version"], text=True).strip()
    state_path = Path(os.environ["AF_SYNTH_DPKG_STATE"])
    state = json.loads(state_path.read_text())
    state[pkg] = {{"status": "installed", "version": ver}}
    state_path.write_text(json.dumps(state))
    with Path(os.environ["AF_SYNTH_LOG"]).open("a") as fh:
        fh.write(json.dumps(["dpkg", *args]) + "\\n")
    sys.exit(0)
if os.path.exists("/usr/bin/dpkg"):
    sys.exit(subprocess.run(["/usr/bin/dpkg", *args]).returncode)
sys.exit(0)
""",
        )
        env.write_executable(env.bin_dir / "grafana-cli", "#!/bin/bash\nexit 0\n")

    def _run_grafana_install(self, env, extra_env=None):
        raw = (ROOT / "packages/package/install/installpackage-grafana").read_text(encoding="utf-8")
        rebased = env.rebase(raw)
        for prefix in (
            "/etc/grafana",
            "/usr/share/grafana-server",
            "/usr/share/grafana",
            "/usr/sbin/grafana-server",
            "/usr/bin/grafana-server",
            "/usr/bin/grafana-cli",
            "/usr/bin/grafana",
        ):
            rebased = rebased.replace(prefix, f"{env.root}{prefix}")
        script_path = env.root / "packages/package/install/installpackage-grafana"
        script_path.parent.mkdir(parents=True, exist_ok=True)
        inject = (
            "require_root() { :; }\n"
            "wait_for_service_ready() { :; }\n"
            'install_apt_signing_key() { mkdir -p "$(dirname "$2")"; printf \'synth-key\\n\' > "$2"; }\n'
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

    def test_stable_behaviour_unchanged_and_disables_update_check(self):
        repo = {"grafana": ["13.3.3", "13.4.0"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            res = self._run_grafana_install(env)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            apt_list = (env.root / "etc/apt/sources.list.d/grafana.list").read_text(encoding="utf-8")
            self.assertIn("https://apt.grafana.com stable main", apt_list)
            ini = (env.root / "etc/grafana/grafana.ini").read_text(encoding="utf-8")
            self.assertIn("check_for_updates = false", ini)
            self.assertEqual(
                (env.root / "var/lib/grafana/.af-version").read_text(encoding="utf-8").strip(),
                "13.4.0",
            )

    def test_nightly_with_target_version_installs_verified_local_deb(self):
        repo = {"grafana": ["13.4.0"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            # Pre-existing stable APT list must be removed on nightly
            (env.root / "etc/apt/sources.list.d/grafana.list").write_text("deb https://apt.grafana.com stable main\n", encoding="utf-8")
            res = self._run_grafana_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "nightly",
                    "AF_TARGET_VERSION": "13.4.0-49682211801",
                    "AF_VERSION_SCHEME": "semver",
                },
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse((env.root / "etc/apt/sources.list.d/grafana.list").exists())
            dpkg_cmds = [c for c in env.commands() if c[:2] == ["dpkg", "-i"]]
            self.assertEqual(len(dpkg_cmds), 1)
            self.assertEqual(env.dpkg_state()["grafana"]["version"], "13.4.0-49682211801")
            ini = (env.root / "etc/grafana/grafana.ini").read_text(encoding="utf-8")
            self.assertIn("check_for_updates = false", ini)
            self.assertEqual(
                (env.root / "var/lib/grafana/.af-version").read_text(encoding="utf-8").strip(),
                "13.4.0-49682211801",
            )

    def test_nightly_without_target_version_selects_highest_semver_nightly(self):
        repo = {"grafana": ["13.4.0"]}
        with SyntheticAptEnvironment(repo) as env:
            self._configure_env(env)
            res = self._run_grafana_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"},
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(env.dpkg_state()["grafana"]["version"], "13.4.0-49939552719")
            self.assertEqual(
                (env.root / "var/lib/grafana/.af-version").read_text(encoding="utf-8").strip(),
                "13.4.0-49939552719",
            )

    def test_channel_switch_both_directions(self):
        repo = {"grafana": ["13.4.0-49939552719", "13.4.0"]}
        with SyntheticAptEnvironment(repo, installed={"grafana": "13.4.0"}) as env:
            self._configure_env(env)
            receipt = env.root / "var/lib/grafana/.af-version"
            receipt.write_text("13.4.0\n", encoding="utf-8")
            (env.root / "etc/apt/sources.list.d/grafana.list").write_text("deb https://apt.grafana.com stable main\n", encoding="utf-8")

            # Stable -> Nightly with AF_CHANNEL_SWITCH=1
            to_nightly = self._run_grafana_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "nightly",
                    "AF_TARGET_VERSION": "13.4.0-49939552719",
                    "AF_VERSION_SCHEME": "semver",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(to_nightly.returncode, 0, to_nightly.stdout + to_nightly.stderr)
            self.assertEqual(receipt.read_text(encoding="utf-8").strip(), "13.4.0-49939552719")
            self.assertFalse((env.root / "etc/apt/sources.list.d/grafana.list").exists())

            # Nightly -> Stable without AF_CHANNEL_SWITCH=1 is refused by APT downgrade guard
            blocked = self._run_grafana_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_TARGET_VERSION": "13.4.0",
                    "AF_VERSION_SCHEME": "semver",
                },
            )
            self.assertNotEqual(blocked.returncode, 0)
            self.assertEqual(receipt.read_text(encoding="utf-8").strip(), "13.4.0-49939552719")

            # Nightly -> Stable with AF_CHANNEL_SWITCH=1 restores grafana.list and downgrades cleanly
            to_stable = self._run_grafana_install(
                env,
                extra_env={
                    "AF_UPDATE_CHANNEL": "stable",
                    "AF_TARGET_VERSION": "13.4.0",
                    "AF_VERSION_SCHEME": "semver",
                    "AF_CHANNEL_SWITCH": "1",
                },
            )
            self.assertEqual(to_stable.returncode, 0, to_stable.stdout + to_stable.stderr)
            self.assertTrue((env.root / "etc/apt/sources.list.d/grafana.list").exists())
            install_cmds = [c for c in env.commands() if c[:2] == ["apt-get", "install"]]
            self.assertIn("--allow-downgrades", install_cmds[-1])
            self.assertIn("grafana=13.4.0", install_cmds[-1])
            self.assertEqual(receipt.read_text(encoding="utf-8").strip(), "13.4.0")

    def test_fail_closed_on_missing_digest_tampered_deb_untrusted_url_bad_version_and_arch(self):
        for label, kwargs in (
            ("missing_sha256", {"omit_sha256": True}),
            ("tampered_deb", {"tamper_deb": True}),
            ("untrusted_url", {"untrusted_url": True}),
            ("unsupported_arch", {"arch": "i386"}),
        ):
            with self.subTest(case=label):
                with SyntheticAptEnvironment({"grafana": ["13.4.0"]}) as env:
                    self._configure_env(env, **kwargs)
                    res = self._run_grafana_install(
                        env,
                        extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_VERSION_SCHEME": "semver"},
                    )
                    self.assertNotEqual(res.returncode, 0, f"{label} should fail closed")
                    self.assertFalse((env.root / "var/lib/grafana/.af-version").exists())

        with SyntheticAptEnvironment({"grafana": ["13.4.0"]}) as env:
            self._configure_env(env)
            res_ver = self._run_grafana_install(
                env,
                extra_env={"AF_UPDATE_CHANNEL": "nightly", "AF_TARGET_VERSION": "13.4.0;evil"},
            )
            self.assertNotEqual(res_ver.returncode, 0)

            res_chan = self._run_grafana_install(env, extra_env={"AF_UPDATE_CHANNEL": "beta"})
            self.assertNotEqual(res_chan.returncode, 0)
            self.assertIn("Invalid AF_UPDATE_CHANNEL", res_chan.stderr)


if __name__ == "__main__":
    unittest.main()
