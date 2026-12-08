"""Scoped tests for Threadfin pinned and Pi-hole vendor-managed exact-version policies."""
import hashlib
import json
import os
import shutil
import unittest
from pathlib import Path

from tests.test_marketplace_catalog_lifecycle_matrix import InstallerFixture

ROOT = Path(__file__).resolve().parents[1]

THREADFIN_PINNED_VERSION = "1.2.37"
THREADFIN_PINNED_DIGESTS = {
    "amd64": (
        "Threadfin_linux_amd64_glibc_2.31_compat",
        "0b80a1bb5dc270c35288531408657189fd27c2e4346686743ebd36f3b6acbe42",
    ),
    "arm64": (
        "Threadfin_linux_arm64",
        "1e5e6f065cf2470d1460fae80c68c9631ca79e67ff76f83d47ab4bcb9ceb6213",
    ),
    "armhf": (
        "Threadfin_linux_arm",
        "d64e6b7f8a1ab8aebdd37d06bfb0bddb991c68c9fed52e25530b92ead10c8328",
    ),
}


def _commands(fixture: InstallerFixture) -> list[list[str]]:
    log = fixture.root / "commands.jsonl"
    if not log.exists():
        return []
    return [json.loads(line) for line in log.read_text().splitlines() if line]


def _patch_command(fixture: InstallerFixture, command: str, old: str, new: str) -> None:
    for directory in (fixture.commands, fixture.root / "usr/bin", fixture.root / "usr/sbin"):
        path = directory / command
        source = path.read_text()
        assert old in source, f"{old!r} not found in {path}"
        path.write_text(source.replace(old, new, 1))


class ThreadfinExactVersionPolicyTests(unittest.TestCase):

    def test_threadfin_enforces_pinned_sha256_without_override(self):
        for arch in THREADFIN_PINNED_DIGESTS:
            with self.subTest(arch=arch), InstallerFixture("threadfin") as fixture:
                _patch_command(
                    fixture,
                    "dpkg",
                    "print('amd64' if '--print-architecture' in arguments else '')",
                    f"print({arch!r} if '--print-architecture' in arguments else '')",
                )
                # Explicit None removes InstallerFixture's test SHA override so the real pinned digest is enforced.
                res = fixture.run("install", AF_THREADFIN_SHA256=None)
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertIn("SHA-256 digest mismatch", res.stderr)
                self.assertFalse(fixture.lock.exists())
                self.assertFalse((fixture.root / "var/lib/threadfin/.af-version").exists())
                self.assertFalse((fixture.root / "usr/local/bin/threadfin").exists())


    def test_threadfin_rejects_malformed_or_symlinked_settings_fail_closed(self):
        for bad_payload in (
            "{not-valid-json",
            "[]\n",
            '{"bindIpAddress": ""}\n',
            '{"version": "", "bindIpAddress": ""}\n',
            '{"version": "0.5.0", "bindIpAddress": 42}\n',
        ):
            with self.subTest(bad_payload=bad_payload), InstallerFixture("threadfin") as fixture:
                settings_path = fixture.file("var/lib/threadfin/conf/settings.json", bad_payload)
                res = fixture.run("install", port=34401)
                self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
                self.assertFalse(fixture.lock.exists())
                self.assertEqual(settings_path.read_text(encoding="utf-8"), bad_payload)

        with InstallerFixture("threadfin") as fixture:
            outside = fixture.file("srv/outside-settings.json", '{"version":"0.5.0","bindIpAddress":""}\n')
            conf_dir = fixture.root / "var/lib/threadfin/conf"
            conf_dir.mkdir(parents=True, exist_ok=True)
            link_path = conf_dir / "settings.json"
            link_path.symlink_to(outside)
            res = fixture.run("install", port=34401)
            self.assertNotEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertFalse(fixture.lock.exists())
            self.assertEqual(outside.read_text(encoding="utf-8"), '{"version":"0.5.0","bindIpAddress":""}\n')


if __name__ == "__main__":
    unittest.main()
