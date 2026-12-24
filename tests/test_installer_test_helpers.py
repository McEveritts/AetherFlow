"""The /bin/sh mock library must behave like the Python mocks and real tools it stands in for."""

import json
from pathlib import Path
import subprocess
import tempfile
import unittest

from tests.installer_test_helpers import shell_mock


class ShellMockLibraryTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="af-shell-mock-")))

    def run_mock(self, body, *args, stdin=""):
        mock = self.root / "mock-command"
        mock.write_text(shell_mock(f'CALL_LOG="{self.root}/calls.jsonl"\n{body}'), encoding="utf-8")
        mock.chmod(0o755)
        return subprocess.run(
            [str(mock), *args], input=stdin, env={"LANG": "C.UTF-8"}, capture_output=True, text=True, timeout=10
        )

    def test_call_log_matches_json_dumps(self):
        calls = [
            [],
            ["install", "-y", "-qq", "app=1.2~rc1+dfsg-1"],
            ["", " ", "two words", "*", "$HOME", "`id`", "%s\\n", "-n", "~"],
            ['say "hi"', "back\\slash", "tab\there", "line\nbreak", "café", "\x7f"],
        ]
        for args in calls:
            result = self.run_mock('log_call mock-command "$@"', *args)
            self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""), args)
        self.assertEqual(
            (self.root / "calls.jsonl").read_text(encoding="utf-8"),
            "".join(json.dumps(["mock-command", *args]) + "\n" for args in calls),
        )

    def test_dpkg_format_substitutes_every_known_field(self):
        body = 'print_dpkg_format "$1" installed "1:2.0~rc1-1"'
        for template, expected in (
            (r"${db:Status-Status} ${Version}\n", "installed 1:2.0~rc1-1\n"),
            (r"${Version}|${Version}", "1:2.0~rc1-1|1:2.0~rc1-1"),
            (r"a * b\n\n", "a * b\n\n"),
            ("", ""),
        ):
            self.assertEqual(self.run_mock(body, template).stdout, expected)

    def test_curl_arguments_and_body_delivery(self):
        (self.root / "body").write_bytes(b"payload\n")
        report = 'parse_curl_args "$@"; printf "%s|%s|%s" "$url" "$output" "$write_out"'
        result = self.run_mock(
            report, "-fsSL", "-K", "-", "-o", "out file", "-w", "%{http_code}", "https://example.test/a?b=1", stdin="header = x\n"
        )
        self.assertEqual(result.stdout, "https://example.test/a?b=1|out file|%{http_code}")

        deliver = f'parse_curl_args "$@"; send_body "{self.root}/body"'
        self.assertEqual(self.run_mock(deliver, "https://example.test").stdout, "payload\n")
        self.assertEqual(self.run_mock(deliver, "-o", "/dev/null", "https://example.test").stdout, "")
        self.assertEqual(self.run_mock(deliver, "-o", f"{self.root}/out", "https://example.test").stdout, "")
        self.assertEqual((self.root / "out").read_bytes(), b"payload\n")

    def test_version_comparison_uses_debian_ordering(self):
        for left, operator, right, expected in (
            ("1.0~rc1", "lt", "1.0", 0),
            ("1.0", "lt", "1.0~rc1", 1),
            ("2:1.0", "ge", "1:9.0", 0),
        ):
            result = self.run_mock('compare_versions "$@"', "--compare-versions", left, operator, right)
            self.assertEqual(result.returncode, expected, (left, operator, right))


if __name__ == "__main__":
    unittest.main()
