"""Jellyfin binds to loopback by default, keeps operator addresses, and never follows symlinks."""

import os
from pathlib import Path
import stat
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET

from tests.installer_test_helpers import ROOT, common_functions
from tests.test_apt_exact_versions import SyntheticAptEnvironment


INSTALLER = (ROOT / "packages/package/install/installpackage-jellyfin").read_text(encoding="utf-8")
VERSION = "12.4+deb13"
REPO = {name: [VERSION] for name in ("jellyfin", "jellyfin-server", "jellyfin-web")}
NAMESPACES = (
    'xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema"'
)


def network_xml(addresses, port=8096):
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        f"<NetworkConfiguration {NAMESPACES}>\n"
        "  <BaseUrl>/media</BaseUrl>\n"
        f"  <InternalHttpPort>{port}</InternalHttpPort>\n"
        "  <EnableRemoteAccess>true</EnableRemoteAccess>\n"
        f"  {addresses}\n"
        "  <KnownProxies>\n    <string>127.0.0.1</string>\n  </KnownProxies>\n"
        "</NetworkConfiguration>\n"
    )


DEFAULT_BINDINGS = {
    "absent": "",
    "self-closing": "<LocalNetworkAddresses />",
    "blank": "<LocalNetworkAddresses>\n  </LocalNetworkAddresses>",
    "blank entry": "<LocalNetworkAddresses><string /><string> </string></LocalNetworkAddresses>",
}
OPERATOR_BINDINGS = {
    "LAN address": ["192.168.1.20"],
    "loopback and LAN": ["127.0.0.1", "10.0.0.5"],
    "every IPv4 interface": ["0.0.0.0"],
    "every IPv6 interface": ["::"],
    "interface name": ["eth0"],
    "already loopback": ["127.0.0.1"],
}


def operator_xml(values):
    entries = "".join(f"<string>{value}</string>" for value in values)
    return network_xml(f"<LocalNetworkAddresses>{entries}</LocalNetworkAddresses>")


def addresses(path):
    nodes = ET.fromstring(path.read_bytes()).findall("LocalNetworkAddresses")
    assert len(nodes) == 1, f"{len(nodes)} LocalNetworkAddresses elements"
    return [entry.text for entry in nodes[0].findall("string")]


class JellyfinInstallerBindTests(unittest.TestCase):
    """Run the real installer against a synthetic host."""

    def install(self, env, **extra_env):
        (env.root / "etc/os-release").write_text(
            'ID=debian\nVERSION_CODENAME=trixie\nVERSION_ID="13"\n', encoding="utf-8",
        )
        env.write_executable(
            env.bin_dir / "dpkg",
            '#!/bin/bash\n[[ "${1:-}" != --print-architecture ]] || { echo amd64; exit 0; }\nexec /usr/bin/dpkg "$@"\n',
        )
        # Record the configuration Jellyfin would read each time the service starts.
        real_systemctl = env.bin_dir / "systemctl.synthetic"
        if not real_systemctl.exists():
            (env.bin_dir / "systemctl").rename(real_systemctl)
        env.write_executable(
            env.bin_dir / "systemctl",
            "#!/bin/bash\n"
            'case "${1:-}" in enable|start|restart)\n'
            f'    cp "{env.root}/etc/jellyfin/network.xml" "{env.root}/at-start.xml" ;;\n'
            "esac\n"
            f'exec "{real_systemctl}" "$@"\n',
        )
        rebased = env.rebase(INSTALLER)
        self.assertEqual(env.find_unrebased_paths(rebased), [])
        stubs = (
            "require_root() { :; }\n"
            "wait_for_service_ready() { :; }\n"
            'seed_jellyfin_master_user() { printf "SEED %s %s fresh=%s\\n" "$1" "$2" "$AF_SEED_FRESH_DATA"; }\n'
            'install_apt_signing_key() { printf "key\\n" > "$2"; }\n'
        )
        script = env.root / "packages/package/install/installpackage-jellyfin"
        script.parent.mkdir(parents=True, exist_ok=True)
        script.write_text(rebased.replace("\nrequire_root\n", f"\n{stubs}\nrequire_root\n", 1), encoding="utf-8")
        return subprocess.run(
            ["bash", str(script)], env=env.env(extra_env), text=True, capture_output=True, timeout=60,
        )

    def test_fresh_install_binds_loopback_before_the_first_managed_start(self):
        with SyntheticAptEnvironment(REPO) as env:
            (env.root / "etc/jellyfin").rmdir()
            result = self.install(env)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = env.root / "etc/jellyfin/network.xml"
            self.assertEqual(addresses(config), ["127.0.0.1"])
            self.assertEqual(ET.fromstring(config.read_bytes()).findtext("InternalHttpPort"), "8096")
            self.assertEqual(addresses(env.root / "at-start.xml"), ["127.0.0.1"])
            # First-run account setup still runs, over loopback, on the configured port.
            self.assertIn("SEED 8096 jellyfin fresh=1", result.stdout)

    def test_update_binds_loopback_when_no_address_is_configured(self):
        for label, binding in DEFAULT_BINDINGS.items():
            with self.subTest(binding=label), SyntheticAptEnvironment(REPO, installed={k: VERSION for k in REPO}) as env:
                config = env.root / "etc/jellyfin/network.xml"
                config.write_text(network_xml(binding), encoding="utf-8")
                result = self.install(env, AF_PACKAGE_ACTION="update")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(addresses(config), ["127.0.0.1"])
                self.assertEqual(addresses(env.root / "at-start.xml"), ["127.0.0.1"])
                settings = ET.fromstring(config.read_bytes())
                self.assertEqual(settings.findtext("BaseUrl"), "/media")
                self.assertEqual(settings.findtext("EnableRemoteAccess"), "true")
                self.assertEqual(settings.findtext("KnownProxies/string"), "127.0.0.1")

    def test_update_keeps_operator_addresses(self):
        for label, values in OPERATOR_BINDINGS.items():
            with self.subTest(binding=label), SyntheticAptEnvironment(REPO, installed={k: VERSION for k in REPO}) as env:
                config = env.root / "etc/jellyfin/network.xml"
                config.write_text(operator_xml(values), encoding="utf-8")
                result = self.install(env, AF_PACKAGE_ACTION="update")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(addresses(config), values)

    def test_symlinked_config_stops_the_installer_before_packages_change(self):
        for label in ("network.xml", "config directory"):
            with self.subTest(symlink=label), SyntheticAptEnvironment(REPO) as env:
                victim = env.root / "victim"
                victim.mkdir()
                original = network_xml("")
                (victim / "network.xml").write_text(original, encoding="utf-8")
                config_dir = env.root / "etc/jellyfin"
                if label == "network.xml":
                    (config_dir / "network.xml").symlink_to(victim / "network.xml")
                else:
                    config_dir.rmdir()
                    config_dir.symlink_to(victim)
                result = self.install(env)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual((victim / "network.xml").read_text(encoding="utf-8"), original)
                self.assertFalse(any(command[0] == "apt-get" for command in env.commands()))


class LoopbackBindHelperTests(unittest.TestCase):
    """Exercise the bind helper alone, where the installer's earlier path check cannot mask it."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="af-jellyfin-bind-", dir="/var/tmp")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.config = self.root / "etc/jellyfin/network.xml"
        self.config.parent.mkdir(parents=True)

    def bind(self, path=None):
        start = INSTALLER.index("\nensure_jellyfin_loopback_bind() {\n") + 1
        helper = INSTALLER[start:INSTALLER.index("\n}\n", start) + 3]
        script = "\n".join((
            "set -euo pipefail", common_functions("safe_config_python"), helper, 'ensure_jellyfin_loopback_bind "$1"',
        ))
        return subprocess.run(
            ["bash", "-s", "--", str(path or self.config)], input=script, text=True, capture_output=True, timeout=30,
        )

    def assert_no_temporary_files(self):
        self.assertEqual([p.name for p in self.config.parent.iterdir() if p.name.startswith(".af-config.")], [])

    def test_rewrite_keeps_mode_and_owner_and_is_idempotent(self):
        self.config.write_text(network_xml(""), encoding="utf-8")
        self.config.chmod(0o640)
        before = self.config.stat()
        self.assertEqual(self.bind().returncode, 0)
        after = self.config.stat()
        self.assertEqual(stat.S_IMODE(after.st_mode), 0o640)
        self.assertEqual((after.st_uid, after.st_gid), (before.st_uid, before.st_gid))
        self.assertNotEqual(after.st_ino, before.st_ino, "the file should be replaced, not edited in place")
        self.assertEqual(addresses(self.config), ["127.0.0.1"])

        written = self.config.read_bytes()
        self.assertEqual(self.bind().returncode, 0)
        self.assertEqual(self.config.read_bytes(), written)
        self.assertEqual(self.config.stat().st_ino, after.st_ino)
        self.assert_no_temporary_files()

    def test_operator_file_is_not_rewritten(self):
        self.config.write_text(operator_xml(["192.168.1.20"]), encoding="utf-8")
        before = (self.config.read_bytes(), self.config.stat().st_ino)
        self.assertEqual(self.bind().returncode, 0)
        self.assertEqual((self.config.read_bytes(), self.config.stat().st_ino), before)

    def test_missing_and_empty_files_get_a_private_loopback_config(self):
        for label in ("missing", "empty"):
            with self.subTest(file=label):
                self.config.unlink(missing_ok=True)
                if label == "empty":
                    self.config.touch(mode=0o640)
                self.assertEqual(self.bind().returncode, 0)
                self.assertEqual(ET.fromstring(self.config.read_bytes()).tag, "NetworkConfiguration")
                self.assertEqual(addresses(self.config), ["127.0.0.1"])
                self.assertEqual(stat.S_IMODE(self.config.stat().st_mode) & 0o007, 0)

    def test_duplicate_blank_elements_collapse_to_one(self):
        self.config.write_text(network_xml("<LocalNetworkAddresses /><LocalNetworkAddresses />"), encoding="utf-8")
        self.assertEqual(self.bind().returncode, 0)
        self.assertEqual(addresses(self.config), ["127.0.0.1"])

    def test_unsafe_paths_are_refused_without_touching_the_target(self):
        original = network_xml("")
        cases = {
            "symlinked file": lambda root, victim: (root / "etc/jellyfin/network.xml").symlink_to(victim),
            "hardlinked file": lambda root, victim: os.link(victim, root / "etc/jellyfin/network.xml"),
            "named pipe": lambda root, victim: os.mkfifo(root / "etc/jellyfin/network.xml"),
            "symlinked config directory": lambda root, victim: (
                (root / "etc/jellyfin").rmdir(), (root / "etc/jellyfin").symlink_to(victim.parent)),
            "symlinked parent directory": lambda root, victim: (
                (root / "etc/jellyfin").rmdir(), (root / "etc").rmdir(), (root / "etc").symlink_to(victim.parents[1])),
        }
        for number, (label, build) in enumerate(cases.items()):
            with self.subTest(case=label):
                root = self.root / str(number)
                victim = root / "victim/jellyfin/network.xml"
                victim.parent.mkdir(parents=True)
                victim.write_text(original, encoding="utf-8")
                (root / "etc/jellyfin").mkdir(parents=True)
                build(root, victim)
                self.assertNotEqual(self.bind(root / "etc/jellyfin/network.xml").returncode, 0)
                self.assertEqual(victim.read_text(encoding="utf-8"), original)
                self.assertEqual(list(root.rglob(".af-config.*")), [])

    def test_malformed_config_fails_and_is_left_unchanged(self):
        self.config.write_text("<NetworkConfiguration><Internal", encoding="utf-8")
        self.assertNotEqual(self.bind().returncode, 0)
        self.assertEqual(self.config.read_text(encoding="utf-8"), "<NetworkConfiguration><Internal")
        self.assert_no_temporary_files()


class MediaServerDocumentationTests(unittest.TestCase):
    def test_marketplace_documents_both_bindings(self):
        docs = (ROOT / "docs/marketplace.md").read_text(encoding="utf-8")
        section = docs.split("### Jellyfin and Emby\n", 1)[1].split("\n### ", 1)[0]
        for text in ("127.0.0.1", "LocalNetworkAddresses", "http://+:8097/", "firewall"):
            self.assertIn(text, section)


if __name__ == "__main__":
    unittest.main()
