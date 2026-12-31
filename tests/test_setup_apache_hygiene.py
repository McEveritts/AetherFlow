"""Regression tests for setup Apache MD5 Digest gating, visitor addresses and snakeoil certificate subject hygiene."""

import ipaddress
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
PROMPTS_SH = ROOT / "setup/modules/01-prompts.sh"
SECURITY_SH = ROOT / "setup/modules/04-security.sh"


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "requires POSIX bash")
class SetupApacheHygieneTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-setup-hygiene-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.mock_bin = self.root / "mock-bin"
        self.mock_bin.mkdir(parents=True)
        self.cmd_log = self.root / "commands.log"
        self.apache_etc = self.root / "etc/apache2"
        (self.apache_etc / "sites-enabled").mkdir(parents=True)
        (self.apache_etc / "conf-enabled").mkdir(parents=True)
        (self.apache_etc / "conf-enabled/security.conf").write_text(
            "ServerTokens OS\nServerSignature On\n", encoding="utf-8"
        )
        self.default_docroot = self.root / "var/www/aetherflow-default"
        self.digest_file = self.root / "etc/htpasswd"
        self.basic_file = self.apache_etc / "AetherFlow/htpasswd"
        self._install_mock_tools()

    def _install_mock_tools(self):
        for tool in ("a2enmod", "a2dismod", "a2enconf", "phpenmod"):
            script = self.mock_bin / tool
            script.write_text(
                f'#!/bin/bash\nprintf "%s %s\\n" "{tool}" "$*" >> "$CMD_LOG"\nexit 0\n',
                encoding="utf-8",
            )
            script.chmod(0o755)
        chown = self.mock_bin / "chown"
        chown.write_text("#!/bin/bash\nexit 0\n", encoding="utf-8")
        chown.chmod(0o755)
        htpasswd = self.mock_bin / "htpasswd"
        htpasswd.write_text(
            '#!/bin/bash\nprintf "%s:\\$2y\\$10\\$mockedbcrypthashvalue012345678901234567890123456\\n" "$2"\n',
            encoding="utf-8",
        )
        htpasswd.chmod(0o755)
        openssl = self.mock_bin / "openssl"
        openssl.write_text(
            '#!/bin/bash\nprintf "openssl %s\\n" "$*" >> "$CMD_LOG"\n'
            'out_path=""\n'
            'while [[ $# -gt 0 ]]; do\n'
            '  if [[ "$1" == "-out" ]]; then out_path="$2"; shift 2; continue; fi\n'
            '  shift\n'
            'done\n'
            'if [[ -n "$out_path" ]]; then mkdir -p "$(dirname "$out_path")"; printf "CERT\\n" > "$out_path"; fi\n'
            'exit 0\n',
            encoding="utf-8",
        )
        openssl.chmod(0o755)

    def _run_setup_snippet(self, snippet: str, extra_env=None) -> subprocess.CompletedProcess:
        env = {
            **os.environ,
            "PATH": f"{self.mock_bin}:/usr/bin:/bin",
            "CMD_LOG": str(self.cmd_log),
            "OUTTO": str(self.root / "setup.log"),
            "HTPASSWD": str(self.digest_file),
            "AF_APACHE_HTPASSWD": str(self.basic_file),
            "AF_APACHE_ETC_DIR": str(self.apache_etc),
            "AF_LEGACY_SEEDBOX_ALIASES_CONF": str(self.apache_etc / "sites-enabled/aliases-seedbox.conf"),
            "AF_DEFAULT_DOCROOT": str(self.default_docroot),
            "AF_LEGACY_SRV_LINK": str(self.root / "srv/aetherflow"),
            "AF_PHP_ETC_DIR": str(self.root / "etc/php"),
            "local_setup": f"{ROOT / 'setup'}/",
            "username": "alice",
            "passwd": "StrongPassword123!",
            "REALM": "Welcome to AetherFlow",
        }
        env.pop("AF_ENABLE_LEGACY_SEEDBOX_ALIASES", None)
        env.pop("FQDN", None)
        if extra_env:
            for k, v in extra_env.items():
                if v is None:
                    env.pop(k, None)
                else:
                    env[k] = v
        script = (
            f'set -euo pipefail\n'
            f'source "{PROMPTS_SH}"\n'
            f'source "{SECURITY_SH}"\n'
            f"{snippet}\n"
        )
        return subprocess.run(
            ["bash", "-c", script],
            env=env,
            capture_output=True,
            text=True,
            timeout=15,
        )

    def test_fresh_setup_skips_md5_digest_and_legacy_seedbox_aliases_by_default(self):
        res = self._run_setup_snippet(
            '_write_apache_htpasswd_files "$username" "$passwd" "$REALM"\n_apacheconf'
        )
        self.assertEqual(res.returncode, 0, res.stderr)

        self.assertTrue(self.basic_file.is_file())
        self.assertTrue(self.basic_file.read_text(encoding="utf-8").startswith("alice:$2y$"))
        self.assertFalse(self.digest_file.exists(), "fresh setup must not create MD5 /etc/htpasswd by default")
        self.assertFalse(
            (self.apache_etc / "sites-enabled/aliases-seedbox.conf").exists(),
            "fresh setup must not provision aliases-seedbox.conf by default",
        )
        self.assertTrue((self.apache_etc / "sites-enabled/default-ssl.conf").is_file())
        cmds = self.cmd_log.read_text(encoding="utf-8") if self.cmd_log.exists() else ""
        self.assertNotIn("a2enmod auth_digest", cmds)
        self.assertIn("a2enmod ssl", cmds)

    def _setup_apache(self) -> str:
        res = self._run_setup_snippet("_apacheconf")
        self.assertEqual(res.returncode, 0, res.stderr)
        return self.cmd_log.read_text(encoding="utf-8")

    def test_setup_reads_the_visitor_address_only_from_cloudflare(self):
        cmds = self._setup_apache()
        self.assertIn("a2enmod remoteip\n", cmds)
        self.assertIn("a2enconf cloudflare-remoteip\n", cmds)

        conf = self.apache_etc / "conf-available/cloudflare-remoteip.conf"
        self.assertEqual(conf.stat().st_mode & 0o777, 0o644)
        directives = [
            line.split() for line in conf.read_text(encoding="utf-8").splitlines() if line.strip().startswith("RemoteIP")
        ]
        self.assertEqual(directives[0], ["RemoteIPHeader", "CF-Connecting-IP"])
        self.assertGreater(len(directives), 1, "without trusted ranges, mod_remoteip believes every sender")
        for name, *ranges in directives[1:]:
            self.assertEqual(name, "RemoteIPTrustedProxy")
            self.assertEqual(len(ranges), 1)
            network = ipaddress.ip_network(ranges[0])
            self.assertTrue(network.is_global, f"{network} is not a public Cloudflare range")

    def test_setup_keeps_an_existing_visitor_address_setup(self):
        own = self.apache_etc / "conf-available/own-proxy.conf"
        own.parent.mkdir()
        own.write_text("  RemoteIPHeader X-Forwarded-For\n", encoding="utf-8")
        cmds = self._setup_apache()
        self.assertNotIn("remoteip", cmds)
        self.assertFalse((self.apache_etc / "conf-available/cloudflare-remoteip.conf").exists())

    def test_setup_keeps_an_edited_cloudflare_file(self):
        conf = self.apache_etc / "conf-available/cloudflare-remoteip.conf"
        conf.parent.mkdir()
        conf.write_text("RemoteIPHeader CF-Connecting-IP\n# edited\n", encoding="utf-8")
        cmds = self._setup_apache()
        self.assertIn("a2enconf cloudflare-remoteip\n", cmds)
        self.assertIn("# edited", conf.read_text(encoding="utf-8"))

    def test_snakeoil_cert_uses_neutral_local_subject_and_sanitizes_fqdn(self):
        sec_src = SECURITY_SH.read_text(encoding="utf-8")
        self.assertNotIn("/C=CN/ST=BJ/L=PRC/O=IT/CN=www.example.com", sec_src)
        self.assertNotIn("www.example.com", sec_src)

        cases = [
            (None, "/CN=aetherflow.local"),
            ("", "/CN=aetherflow.local"),
            ("box.example.net", "/CN=box.example.net"),
            ("box.example.net.", "/CN=box.example.net"),
            ("evil/O=Injected", "/CN=aetherflow.local"),
            ("../traversal", "/CN=aetherflow.local"),
            ("bad host name", "/CN=aetherflow.local"),
        ]
        for idx, (fqdn_val, expected_subj) in enumerate(cases):
            with self.subTest(fqdn=fqdn_val):
                self.cmd_log.unlink(missing_ok=True)
                cert_path = self.root / f"certs/snakeoil-{idx}.pem"
                key_path = self.root / f"certs/snakeoil-{idx}.key"
                res = self._run_setup_snippet(
                    "_fix_cert",
                    extra_env={
                        "FQDN": fqdn_val,
                        "AF_SNAKEOIL_CERT": str(cert_path),
                        "AF_SNAKEOIL_KEY": str(key_path),
                    },
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertTrue(cert_path.is_file())
                logged = self.cmd_log.read_text(encoding="utf-8")
                self.assertIn(f"-subj {expected_subj}", logged)


if __name__ == "__main__":
    unittest.main()
