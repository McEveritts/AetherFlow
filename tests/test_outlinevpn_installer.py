"""Outline VPN installer: OCI provenance, secret handling, retention and rollback."""
import base64
import hashlib
import io
import json
from pathlib import Path
import re
import sys
import tarfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_marketplace_catalog_lifecycle_matrix import HOST_COMMAND, InstallerFixture  # noqa: E402

FIXTURE_CERT_DER = b"fixture-outline-certificate"


def write_layer(fixture, files, links=()):
    """Replace the fixture's Outline image layer; the fake registry re-digests it."""
    with tarfile.open(fixture.root / "outline-layer.tar.gz", "w:gz") as output:
        for name, (content, mode) in files.items():
            payload = content.encode()
            entry = tarfile.TarInfo(name)
            entry.size, entry.mode = len(payload), mode
            output.addfile(entry, io.BytesIO(payload))
        for name, target in links:
            entry = tarfile.TarInfo(name)
            entry.type, entry.linkname = tarfile.SYMTYPE, target
            output.addfile(entry)


def default_layer_files():
    executable = HOST_COMMAND
    return {
        "opt/outline-server/app/main.js": ("const O=yield t.reserveFirstFreePort(9090);\n", 0o640),
        "opt/outline-server/bin/outline-ss-server": (executable, 0o750),
        "opt/outline-server/bin/prometheus": (executable, 0o750),
    }


class OutlineVpnInstallerTests(unittest.TestCase):
    def setUp(self):
        self.fixture = InstallerFixture("outlinevpn")
        self.addCleanup(self.fixture.close)
        self.root = self.fixture.root
        # write_lock() detaches af-certbot-sync; never launch a host copy that
        # would outlive the test and write into the fixture during cleanup.
        run = self.fixture.run
        missing_helper = str(self.root / "usr/local/bin/af-certbot-sync")
        self.fixture.run = lambda action="install", port=None, **environment: run(
            action, port, **{"AF_CERTBOT_SYNC_BIN": missing_helper, **environment})

    def path(self, relative):
        return self.root / relative

    def env(self):
        return dict(line.split("=", 1) for line in self.path("etc/outlinevpn/outlinevpn.env").read_text().splitlines())

    def install(self, action="install", **environment):
        result = self.fixture.run(action, **environment)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def receipt(self):
        return self.path("opt/outlinevpn/.af-version").read_text().strip()

    def test_fresh_install_publishes_private_manager_config_without_argv_secret(self):
        self.install()
        env = self.env()
        self.assertEqual(env["SB_API_PORT"], "28441")
        self.assertRegex(env["SB_API_PREFIX"], r"^[A-Za-z0-9_-]{16,64}$")
        self.assertEqual(env["SB_STATE_DIR"], str(self.path("var/lib/outlinevpn")))
        self.assertEqual(env["AF_OUTLINE_PROMETHEUS_PORT"], "28450")
        commands = self.path("commands.jsonl").read_text()
        self.assertNotIn(env["SB_API_PREFIX"], commands, "API secret must never reach a process argument")

        fingerprint = hashlib.sha256(FIXTURE_CERT_DER).hexdigest().upper()
        manager = json.loads(self.path("etc/outlinevpn/manager-config.json").read_text())
        self.assertEqual(manager, {"apiUrl": f"https://192.0.2.2:28441/{env['SB_API_PREFIX']}", "certSha256": fingerprint})
        access = self.path("etc/outlinevpn/access.txt").read_text()
        self.assertEqual(access, f"apiUrl:{manager['apiUrl']}\ncertSha256:{fingerprint}\n")
        for relative, mode in (("etc/outlinevpn/manager-config.json", 0o600), ("etc/outlinevpn/access.txt", 0o600),
                               ("etc/outlinevpn/outlinevpn.env", 0o640), ("etc/outlinevpn/shadowbox-selfsigned.key", 0o640),
                               ("etc/outlinevpn", 0o750), ("var/lib/outlinevpn", 0o750)):
            self.assertEqual(self.path(relative).stat().st_mode & 0o777, mode, relative)

        server = json.loads(self.path("var/lib/outlinevpn/shadowbox_server_config.json").read_text())
        self.assertEqual(server, {"hostname": "192.0.2.2", "portForNewAccessKeys": 28442, "metricsEnabled": False})
        self.assertIn("reserveFirstFreePort(Number(process.env.AF_OUTLINE_PROMETHEUS_PORT)||9090)",
                      self.path("opt/outlinevpn/app/main.js").read_text())
        staged = sorted(str(p.relative_to(self.path("opt/outlinevpn"))) for p in self.path("opt/outlinevpn").rglob("*") if p.is_file())
        self.assertEqual(staged, [".af-version", "app/main.js", "bin/outline-ss-server", "bin/prometheus", "package.json"])
        self.assertTrue(self.path("opt/outlinevpn/bin/outline-ss-server").stat().st_mode & 0o111)
        unit = self.path("etc/systemd/system/af-outlinevpn.service").read_text()
        self.assertIn("User=outlinevpn", unit)
        self.assertIn(f"EnvironmentFile={self.path('etc/outlinevpn/outlinevpn.env')}", unit)
        self.assertIn("KillMode=control-group", unit)
        self.assertEqual(self.receipt(), "2.1.0")
        self.assertTrue(self.fixture.lock.exists())

    def test_update_retains_secret_certificate_and_manager_edits(self):
        self.install()
        env = self.env()
        certificate = self.path("etc/outlinevpn/shadowbox-selfsigned.crt").read_bytes()
        server_config = self.path("var/lib/outlinevpn/shadowbox_server_config.json")
        edited = {"hostname": "vpn.example.net", "portForNewAccessKeys": 31000, "name": "Edited in Manager", "metricsEnabled": True}
        server_config.write_text(json.dumps(edited))
        self.path("var/lib/outlinevpn/shadowbox_config.json").write_text('{"accessKeys":[{"id":"0"}]}\n')

        self.install("update", AF_FIXTURE_VERSION="2.2.0")
        self.assertEqual(self.receipt(), "2.2.0")
        self.assertEqual(self.env(), {**env, "SB_PUBLIC_IP": "vpn.example.net"})
        self.assertEqual(self.path("etc/outlinevpn/shadowbox-selfsigned.crt").read_bytes(), certificate)
        self.assertEqual(json.loads(server_config.read_text()), edited)
        self.assertEqual(json.loads(self.path("var/lib/outlinevpn/shadowbox_config.json").read_text()), {"accessKeys": [{"id": "0"}]})
        manager = json.loads(self.path("etc/outlinevpn/manager-config.json").read_text())
        self.assertEqual(manager["apiUrl"], f"https://vpn.example.net:28441/{env['SB_API_PREFIX']}")

    def test_explicit_overrides_replace_hostname_and_ports(self):
        self.install()
        prefix = self.env()["SB_API_PREFIX"]
        self.install("reinstall", AF_OUTLINEVPN_HOSTNAME="2001:db8::7", AF_OUTLINEVPN_API_PORT="30001",
                     AF_OUTLINEVPN_KEYS_PORT="30002")
        env = self.env()
        self.assertEqual((env["SB_API_PORT"], env["SB_API_PREFIX"], env["SB_PUBLIC_IP"]), ("30001", prefix, "2001:db8::7"))
        server = json.loads(self.path("var/lib/outlinevpn/shadowbox_server_config.json").read_text())
        self.assertEqual((server["hostname"], server["portForNewAccessKeys"]), ("2001:db8::7", 30002))
        manager = json.loads(self.path("etc/outlinevpn/manager-config.json").read_text())
        self.assertEqual(manager["apiUrl"], f"https://[2001:db8::7]:30001/{prefix}")

    def test_runner_port_seeds_fresh_installs_but_never_moves_a_retained_api(self):
        self.install(port=30500)
        self.assertEqual(self.env()["SB_API_PORT"], "30500")
        self.install("update", port=30600, AF_FIXTURE_VERSION="2.2.0")
        self.assertEqual(self.env()["SB_API_PORT"], "30500")
        manager = json.loads(self.path("etc/outlinevpn/manager-config.json").read_text())
        self.assertIn(":30500/", manager["apiUrl"])

    def test_invalid_ports_and_hostname_fail_closed_before_staging(self):
        for environment in ({"AF_OUTLINEVPN_KEYS_PORT": "28441"}, {"AF_OUTLINEVPN_API_PORT": "70000"},
                            {"AF_OUTLINEVPN_HOSTNAME": "bad host;id"}):
            with self.subTest(environment=environment):
                result = self.fixture.run("install", **environment)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.fixture.lock.exists())
                self.assertFalse(self.path("opt/outlinevpn").exists())
                self.assertFalse(self.path("etc/outlinevpn/outlinevpn.env").exists())

    def test_rejects_tampered_or_mismatched_images(self):
        for failure in ("oci-layer-checksum", "oci-arch", "oci-version", "archive"):
            with self.subTest(failure=failure):
                result = self.fixture.run("install", AF_FIXTURE_FAILURE=failure)
                self.assertNotEqual(result.returncode, 0, failure)
                self.assertFalse(self.fixture.lock.exists())
                self.assertFalse(self.path("opt/outlinevpn/.af-version").exists())

    def test_failed_layer_verification_keeps_previous_release(self):
        self.install()
        env = self.env()
        result = self.fixture.run("update", AF_FIXTURE_VERSION="2.2.0", AF_FIXTURE_FAILURE="oci-layer-checksum")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("digest mismatch", result.stdout + result.stderr)
        self.assertEqual(self.receipt(), "2.1.0")
        self.assertEqual(self.env(), env)
        self.assertTrue(self.fixture.lock.exists())

    def test_readiness_failure_rolls_back_update(self):
        self.install()
        env = self.env()
        result = self.fixture.run("update", AF_FIXTURE_VERSION="2.2.0", AF_FIXTURE_FAILURE="readiness")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("did not become ready", result.stdout + result.stderr)
        self.assertEqual(self.receipt(), "2.1.0")
        self.assertEqual(self.env(), env)
        self.assertTrue(self.path("opt/outlinevpn/bin/outline-ss-server").is_file())

    def test_layer_links_are_rejected(self):
        write_layer(self.fixture, default_layer_files(), links=(("opt/outline-server/bin/outline-ss-server-link", "/bin/sh"),))
        result = self.fixture.run("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("non-regular OCI layer entry", result.stdout + result.stderr)
        self.assertFalse(self.path("opt/outlinevpn").exists())

    def test_missing_required_runtime_file_fails(self):
        files = default_layer_files()
        del files["opt/outline-server/bin/prometheus"]
        write_layer(self.fixture, files)
        result = self.fixture.run("install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing bin/prometheus", result.stdout + result.stderr)

    def test_unrecognised_metrics_port_code_keeps_upstream_behaviour(self):
        files = default_layer_files()
        files["opt/outline-server/app/main.js"] = ("const O=yield t.reserveFirstFreePort(9191);\n", 0o640)
        write_layer(self.fixture, files)
        result = self.install()
        self.assertIn("changed its metrics port selection", result.stdout + result.stderr
                      + self.path("var/log/aetherflow/install-outlinevpn.log").read_text())
        self.assertEqual(self.path("opt/outlinevpn/app/main.js").read_text(), "const O=yield t.reserveFirstFreePort(9191);\n")

    def test_retained_uninstall_keeps_credentials_and_purge_removes_them(self):
        self.install()
        retained = ("etc/outlinevpn/access.txt", "etc/outlinevpn/shadowbox-selfsigned.key",
                    "var/lib/outlinevpn/shadowbox_server_config.json")
        result = self.fixture.run("uninstall", DELETE_DATA="false")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(self.fixture.lock.exists())
        self.assertFalse(self.path("opt/outlinevpn").exists())
        self.assertFalse(self.path("etc/systemd/system/af-outlinevpn.service").exists())
        for relative in retained:
            self.assertTrue(self.path(relative).is_file(), relative)
        prefix = self.env()["SB_API_PREFIX"]

        self.install()
        self.assertEqual(self.env()["SB_API_PREFIX"], prefix, "reinstall must reuse the retained Manager credentials")

        result = self.fixture.run("uninstall", DELETE_DATA="true")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for relative in retained:
            self.assertFalse(self.path(relative).exists(), relative)
        self.assertFalse(self.path("var/lib/outlinevpn").exists())
        self.assertFalse(self.path("etc/outlinevpn").exists())


if __name__ == "__main__":
    unittest.main()
