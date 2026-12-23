"""Targeted fixtures for Notifiarr and Unpackerr Servarr effective-URL workflows."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

try:
    import tomllib
except ModuleNotFoundError:  # Python 3.10 compatibility
    tomllib = None

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions, replace_paths_once


def parse_toml(text):
    if tomllib is not None:
        return tomllib.loads(text)
    raise unittest.SkipTest("tomllib unavailable on Python < 3.11")


def servarr_xml(api_key=None, port=None, url_base=None, bind_address=None, extra=""):
    parts = ["<Config>"]
    if bind_address is not None:
        parts.append(f"  <BindAddress>{bind_address}</BindAddress>")
    if port is not None:
        parts.append(f"  <Port>{port}</Port>")
    if url_base is not None:
        parts.append(f"  <UrlBase>{url_base}</UrlBase>")
    if api_key is not None:
        parts.append(f"  <ApiKey>{api_key}</ApiKey>")
    if extra:
        parts.append(extra)
    parts.append("</Config>\n")
    return "\n".join(parts)


class MarketplaceServarrIntegrationTests(unittest.TestCase):
    def test_common_helper_bounded_read_validation_and_idempotency(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            helpers = common_functions("safe_config_python", "validate_config_paths", "sync_servarr_toml_config")
            rebased = replace_paths_once(helpers, [("/var/lib/", str(root) + "/var/lib/")])

            def write_file(rel, content):
                target = root / rel
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(content, encoding="utf-8")
                return target

            bad_cases = (
                ("sonarr", '<!DOCTYPE foo [<!ENTITY x "y">]><Config><ApiKey>bad-dtd-tok</ApiKey></Config>'),
                ("radarr", "<Other><ApiKey>bad-root-tok</ApiKey></Other>"),
                ("lidarr", "<Config><Port>70000</Port><ApiKey>bad-port-tok</ApiKey></Config>"),
                ("readarr", "<Config><BindAddress>127.0.0.1:9999</BindAddress><ApiKey>bad-host-tok</ApiKey></Config>"),
                ("prowlarr", "<Config><UrlBase>/a?x=1</UrlBase><ApiKey>bad-base-tok</ApiKey></Config>"),
            )
            for app, content in bad_cases:
                write_file(f"var/lib/{app}/config.xml", content)

            conf = root / "etc/notifiarr/notifiarr.conf"
            program = (
                rebased
                + '\nlog_info() { printf "LOG_INFO: %s\\n" "$*"; }\n'
                + 'log_warn() { printf "LOG_WARN: %s\\n" "$*"; }\n'
                + 'sync_servarr_toml_config notifiarr "$1" 5454 "$2"\n'
            )
            res = subprocess.run(
                ["bash", "-euc", program, "fixture", str(conf), str(root / "var/log/notifiarr")],
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            parsed = parse_toml(conf.read_text())
            for app, _ in bad_cases:
                self.assertNotIn(app, parsed)
            for leaked in ("bad-dtd-tok", "bad-root-tok", "bad-port-tok", "bad-host-tok", "bad-base-tok"):
                self.assertNotIn(leaked, res.stdout + res.stderr)

            valid_tok = "fx-unit-sonarr-tok"
            write_file("var/lib/sonarr/config.xml", servarr_xml(
                api_key=valid_tok, port=18999, url_base="/sonarr"
            ))
            up_conf = write_file(
                "etc/unpackerr/unpackerr.conf",
                "interval = \"2m\"\n\n[[\"sonarr\"]] # keep this heading\n"
                "  url = 'http://127.0.0.1:8989' # legacy\n"
                f"  api_key = '{valid_tok}'\n",
            )
            up_program = (
                rebased
                + '\nlog_info() { printf "LOG_INFO: %s\\n" "$*"; }\n'
                + 'log_warn() { printf "LOG_WARN: %s\\n" "$*"; }\n'
                + 'sync_servarr_toml_config unpackerr "$1"\n'
            )
            res1 = subprocess.run(
                ["bash", "-euc", up_program, "fixture", str(up_conf)],
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
            parsed_up = parse_toml(up_conf.read_text())
            self.assertEqual(parsed_up["sonarr"][0]["url"], "http://127.0.0.1:18999/sonarr")
            self.assertEqual(parsed_up["sonarr"][0]["api_key"], valid_tok)
            self.assertIn("# keep this heading", up_conf.read_text())
            self.assertIn("# legacy", up_conf.read_text())
            self.assertNotIn(valid_tok, res1.stdout + res1.stderr)

            before_stat = (up_conf.stat().st_ino, up_conf.stat().st_mtime_ns, up_conf.read_bytes())
            res2 = subprocess.run(
                ["bash", "-euc", up_program, "fixture", str(up_conf)],
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(res2.returncode, 0, res2.stdout + res2.stderr)
            after_stat = (up_conf.stat().st_ino, up_conf.stat().st_mtime_ns, up_conf.read_bytes())
            self.assertEqual(before_stat, after_stat)

            edited = up_conf.read_text().replace(
                'url = "http://127.0.0.1:18999/sonarr"',
                'url = "http://127.0.0.1:29999/custom-proxy"',
                1,
            )
            up_conf.write_text(edited)
            res3 = subprocess.run(
                ["bash", "-euc", up_program, "fixture", str(up_conf)],
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.assertEqual(res3.returncode, 0, res3.stdout + res3.stderr)
            self.assertEqual(
                parse_toml(up_conf.read_text())["sonarr"][0]["url"],
                "http://127.0.0.1:29999/custom-proxy",
            )


if __name__ == "__main__":
    unittest.main()
