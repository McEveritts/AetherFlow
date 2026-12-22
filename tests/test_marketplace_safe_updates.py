#!/usr/bin/env python3
import base64
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from installer_test_helpers import common_functions


class SafeMarketplaceUpdatesTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="af-safe-updates-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "tmp").mkdir(parents=True, exist_ok=True)

        preamble = r"""set -euo pipefail
log_info() { printf '%s\n' "$*" >> "${LOGFILE:-/dev/null}"; }
log_warn() { printf '%s\n' "$*" >> "${LOGFILE:-/dev/null}"; }
log_error() { printf '%s\n' "$*" >&2; }
print_warn() { printf '%s\n' "$*" >&2; }
print_error() { printf '%s\n' "$*" >&2; }
command_exists() { command -v "$1" >/dev/null 2>&1; }
"""
        helpers = common_functions(
            "systemd_unit_inactive",
            "stop_systemd_unit",
            "quiesce_services_for_rollback",
            "af_cleanup_job_scratch",
            "_af_redact_awk",
            "_af_redact_sed",
            "_af_redact_without_python",
            "_af_redact_ascii_fallback",
            "_af_truncate_receipt_field",
            "af_write_failure_receipt",
            "check_disk_space",
        )
        self.common_script = self.root / "common.sh"
        self.common_script.write_text(preamble + helpers, encoding="utf-8")

    def test_af_cleanup_job_scratch_preserves_dir_when_requested_or_error(self):
        """Regression test: calling af_cleanup_job_scratch after declare -F af_cleanup_job_scratch
        with AF_PRESERVE_SCRATCH=1 (or non-zero $rc) preserves $AF_JOB_SCRATCH_DIR.
        """
        # Case 1: AF_PRESERVE_SCRATCH=1 after declare -F (which sets $? to 0)
        scratch_dir_1 = self.root / "tmp/scratch-preserve-flag"
        scratch_dir_1.mkdir(parents=True, exist_ok=True)
        (scratch_dir_1 / "data.txt").write_text("recovery-data", encoding="utf-8")
        script_1 = f"""
source "{self.common_script}"
AF_JOB_SCRATCH_DIR="{scratch_dir_1}"
export AF_JOB_SCRATCH_DIR
export AF_PRESERVE_SCRATCH=1
declare -F af_cleanup_job_scratch >/dev/null 2>&1 && af_cleanup_job_scratch
"""
        res_1 = subprocess.run(["bash", "-c", script_1], capture_output=True, text=True)
        self.assertEqual(res_1.returncode, 0)
        self.assertTrue(scratch_dir_1.exists(), "AF_JOB_SCRATCH_DIR must be preserved when AF_PRESERVE_SCRATCH=1")
        self.assertTrue((scratch_dir_1 / "data.txt").exists())

        # Case 2: Explicit non-zero rc passed to af_cleanup_job_scratch with backup directory
        scratch_dir_2 = self.root / "tmp/scratch-preserve-rc"
        scratch_dir_2.mkdir(parents=True, exist_ok=True)
        (scratch_dir_2 / "backup").mkdir(parents=True, exist_ok=True)
        (scratch_dir_2 / "backup/data.txt").write_text("backup-data", encoding="utf-8")
        script_2 = f"""
source "{self.common_script}"
AF_JOB_SCRATCH_DIR="{scratch_dir_2}"
export AF_JOB_SCRATCH_DIR
rc=2
declare -F af_cleanup_job_scratch >/dev/null 2>&1 && af_cleanup_job_scratch "$rc" || true
"""
        subprocess.run(["bash", "-c", script_2], capture_output=True, text=True)
        self.assertTrue(scratch_dir_2.exists(), "AF_JOB_SCRATCH_DIR must be preserved on non-zero exit with backup")
        self.assertTrue((scratch_dir_2 / "backup/data.txt").exists())

        # Case 3: When exit code is 0 and AF_PRESERVE_SCRATCH is not 1, scratch dir is cleaned up
        scratch_dir_3 = self.root / "tmp/scratch-normal-cleanup"
        scratch_dir_3.mkdir(parents=True, exist_ok=True)
        (scratch_dir_3 / "data.txt").write_text("temp-data", encoding="utf-8")
        script_3 = f"""
source "{self.common_script}"
AF_JOB_SCRATCH_DIR="{scratch_dir_3}"
export AF_JOB_SCRATCH_DIR
declare -F af_cleanup_job_scratch >/dev/null 2>&1 && af_cleanup_job_scratch 0
"""
        res_3 = subprocess.run(["bash", "-c", script_3], capture_output=True, text=True)
        self.assertEqual(res_3.returncode, 0)
        self.assertFalse(scratch_dir_3.exists(), "AF_JOB_SCRATCH_DIR should be removed on successful completion")

    def test_check_disk_space_fails_closed(self):
        """Verify check_disk_space fails closed on df errors, empty/non-numeric output,
        insufficient disk space, insufficient free inodes, and tmpfs/ramfs staging."""
        test_cases = [
            # 1. df fails completely (fails closed on df -PT)
            ("df() { return 1; }; check_disk_space /opt 512", False, "is on tmpfs filesystem or filesystem type is unknown"),
            # 2. df returns empty output (fails closed on df -PT)
            ("df() { echo ''; }; check_disk_space /opt 512", False, "is on tmpfs filesystem or filesystem type is unknown"),
            # 2b. df -Pk fails when df -PT succeeds
            (
                "df() { if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 ext4 10000000 1000 9999000 1%% /\\n'; else return 1; fi; }; check_disk_space /opt 512",
                False,
                "Unable to determine free disk space",
            ),
            # 2c. df -Pk returns empty output when df -PT succeeds
            (
                "df() { if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 ext4 10000000 1000 9999000 1%% /\\n'; else echo ''; fi; }; check_disk_space /opt 512",
                False,
                "Unable to determine free disk space",
            ),
            # 3. df returns non-numeric output
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 1000 500 N/A 50%% /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                False,
                "Unable to determine free disk space",
            ),
            # 4. df returns insufficient free disk space
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 1000 900 100 90%% /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                False,
                "Insufficient free disk space",
            ),
            # 5. df returns insufficient free inodes
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% /\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 10000 9990 10 99%% /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                False,
                "Insufficient or unknown free inodes",
            ),
            # 6. df returns empty/unknown inodes
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% /\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 10000 9990 - - /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                False,
                "Insufficient or unknown free inodes",
            ),
            # 7. tmpfs staging rejection when AF_REJECT_TMPFS_STAGING=1
            (
                "export AF_REJECT_TMPFS_STAGING=1; df() { if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\ntmpfs tmpfs 10000000 1000 9999000 1%% /staging\\n'; else command df \"$@\"; fi; }; check_disk_space /staging 512",
                False,
                "is on tmpfs filesystem",
            ),
            # 7g. tmpfs staging rejection on rebased /var/tmp with AF_REJECT_TMPFS_STAGING unset
            (
                f"df() {{ if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\ntmpfs tmpfs 10000000 1000 9999000 1%% {self.root}/var/tmp\\n'; else command df \"$@\"; fi; }}; check_disk_space '{self.root}/var/tmp' 512",
                False,
                "is on tmpfs filesystem",
            ),
            # 7h. ramfs staging rejection on rebased /var/tmp with AF_REJECT_TMPFS_STAGING unset
            (
                f"df() {{ if [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\nramfs ramfs 10000000 1000 9999000 1%% {self.root}/var/tmp\\n'; else command df \"$@\"; fi; }}; check_disk_space '{self.root}/var/tmp' 512",
                False,
                "is on tmpfs filesystem",
            ),
            # 8. Success when disk space and inodes are ample
            (
                "df() { if [[ \"$*\" == *-Pk* ]]; then printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 10000000 1000 9999000 1%% /\\n'; elif [[ \"$*\" == *-Pi* ]]; then printf 'Filesystem Inodes IUsed IFree IUse%% Mounted on\\n/dev/sda1 100000 1000 99000 1%% /\\n'; elif [[ \"$*\" == *-PT* ]]; then printf 'Filesystem Type 1024-blocks Used Available Capacity Mounted on\\n/dev/sda1 ext4 10000000 1000 9999000 1%% /\\n'; else command df \"$@\"; fi; }; check_disk_space /opt 512",
                True,
                "",
            ),
        ]

        for snippet, expect_success, expected_err in test_cases:
            with self.subTest(snippet=snippet[:40]):
                cmd = f'source "{self.common_script}"\n{snippet}\n'
                res = subprocess.run(["bash", "-c", cmd], capture_output=True, text=True)
                if expect_success:
                    self.assertEqual(res.returncode, 0, f"Expected success but got rc={res.returncode}: {res.stderr}")
                else:
                    self.assertNotEqual(res.returncode, 0, f"Expected failure but got rc=0 for: {snippet}")
                    if expected_err:
                        self.assertIn(expected_err, res.stderr)

    def test_quiesce_services_for_rollback_status_query_failures_and_transitional_states(self):
        """Verify quiesce_services_for_rollback in packages/common.sh fails closed on
        status query failures and transitional/active states, and succeeds when inactive."""
        test_dir = self.root / "tmp/quiesce-test"
        test_dir.mkdir(parents=True, exist_ok=True)
        logfile = test_dir / "quiesce.log"

        def run_quiesce(mock_systemctl_body):
            script = f"""
source "{self.common_script}"
set +e
export LOGFILE="{logfile}"
export AF_ROLLBACK_BACKUP="{test_dir}/backup"

print_error() {{
    printf 'ERROR:%s\\n' "$*" >&2
}}

systemctl() {{
{mock_systemctl_body}
}}

quiesce_services_for_rollback test-service
"""
            return subprocess.run(["bash", "-c", script], capture_output=True, text=True)

        # 1. systemctl is-active fails with exit status 1 (failed status query) -> fails closed
        res_query_fail = run_quiesce("""
    sub="$1"; shift
    if [ "$sub" = "stop" ]; then return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then return 1; fi
        echo "Failed to connect to bus: Connection refused" >&2
        return 1
    elif [ "$sub" = "show" ]; then return 1
    fi
    return 0
""")
        self.assertNotEqual(res_query_fail.returncode, 0, "quiesce_services_for_rollback must fail when is-active exits 1")
        self.assertIn("failed to stop test-service", res_query_fail.stderr)

        # 2. systemctl is-active returns exit 3 but outputs 'deactivating' -> fails closed
        res_deact_output = run_quiesce("""
    sub="$1"; shift
    if [ "$sub" = "stop" ]; then return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then return 1; fi
        echo "deactivating"
        return 3
    elif [ "$sub" = "show" ]; then
        printf 'LoadState=loaded\\nActiveState=deactivating\\nMainPID=123\\nUnitFileState=enabled\\n'
        return 0
    fi
    return 0
""")
        self.assertNotEqual(res_deact_output.returncode, 0, "quiesce_services_for_rollback must fail when unit is deactivating")
        self.assertIn("failed to stop test-service", res_deact_output.stderr)

        # 3. systemctl show returns ActiveState=deactivating -> fails closed
        res_show_deact = run_quiesce("""
    sub="$1"; shift
    if [ "$sub" = "stop" ]; then return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then return 1; fi
        echo "inactive"
        return 3
    elif [ "$sub" = "show" ]; then
        printf 'LoadState=loaded\\nActiveState=deactivating\\nMainPID=0\\nUnitFileState=enabled\\n'
        return 0
    fi
    return 0
""")
        self.assertNotEqual(res_show_deact.returncode, 0, "quiesce_services_for_rollback must fail when show reports deactivating")
        self.assertIn("failed to stop test-service", res_show_deact.stderr)

        # 4. systemctl show returns ActiveState=active -> fails closed
        res_show_active = run_quiesce("""
    sub="$1"; shift
    if [ "$sub" = "stop" ]; then return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then return 1; fi
        echo "inactive"
        return 3
    elif [ "$sub" = "show" ]; then
        printf 'LoadState=loaded\\nActiveState=active\\nMainPID=456\\nUnitFileState=enabled\\n'
        return 0
    fi
    return 0
""")
        self.assertNotEqual(res_show_active.returncode, 0, "quiesce_services_for_rollback must fail when show reports active")
        self.assertIn("failed to stop test-service", res_show_active.stderr)

        # 5. Verified inactive state -> succeeds (returns 0)
        res_succ = run_quiesce("""
    sub="$1"; shift
    if [ "$sub" = "stop" ]; then return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then return 1; fi
        echo "inactive"
        return 3
    elif [ "$sub" = "show" ]; then
        printf 'LoadState=loaded\\nActiveState=inactive\\nMainPID=0\\nUnitFileState=enabled\\n'
        return 0
    fi
    return 0
""")
        self.assertEqual(res_succ.returncode, 0, f"Expected quiesce_services_for_rollback to succeed, got: {res_succ.stderr}")

        # 6. stop exit 0 + is-active exit 3 with empty output + failed show -> fails closed
        res_empty_active = run_quiesce("""
    sub="$1"; shift
    if [ "$sub" = "stop" ]; then return 0
    elif [ "$sub" = "is-active" ]; then
        if [[ "$*" == *"--quiet"* ]]; then return 1; fi
        return 3
    elif [ "$sub" = "show" ]; then return 1
    fi
    return 0
""")
        self.assertNotEqual(res_empty_active.returncode, 0, "quiesce_services_for_rollback must fail when is-active has empty output and show fails")
        self.assertIn("failed to stop test-service", res_empty_active.stderr)

    def test_af_write_failure_receipt_escapes_quotes_backslashes_tabs_newlines_in_all_fields(self):
        """Verify af_write_failure_receipt escapes quotes, backslashes, tabs, and newlines
        in stage (AF_CURRENT_STAGE), category, and summary to produce valid JSON parsed by json.loads."""
        script = f"""
source "{self.common_script}"
export AF_CURRENT_STAGE=$'stage"name\\\\with\\\\backslashes\\\\tand\\\\nnewline'
af_write_failure_receipt 1 $'stage"name\\\\with\\\\backslashes\\\\tand\\\\nnewline' $'cat"egory\\\\with\\\\backslashes\\\\tand\\\\nnewline' $'sum"mary\\\\with\\\\backslashes\\\\tand\\\\nnewline'
"""
        res = subprocess.run(["bash", "-c", script], capture_output=True, text=True)
        self.assertIn("AF_DIAG_FAILURE=", res.stderr)
        diag_lines = [line for line in res.stderr.splitlines() if "AF_DIAG_FAILURE=" in line]
        self.assertTrue(len(diag_lines) > 0, "AF_DIAG_FAILURE line not found in stderr")
        json_str = diag_lines[0].split("AF_DIAG_FAILURE=", 1)[1]
        data = json.loads(json_str)
        self.assertEqual(data["exit_code"], 1)
        self.assertIn(r'\"', json_str)
        self.assertIn('"', data["stage"])
        self.assertIn('"', data["category"])
        self.assertIn('"', data["summary"])
        for field in ("stage", "category", "summary"):
            self.assertNotIn("\n", data[field])
            self.assertNotIn("\t", data[field])
        self.assertIn("with", data["stage"])
        self.assertIn("backslashes", data["stage"])

    def test_wave24_failure_receipt_masks_secrets_in_python_and_fallback(self):
        """Mask representative secret formats in both python3 and no-Python fallback receipt paths,
        preserving non-secret boundary tokens (bypass/passed/monkey) and JSON validity."""
        boundary = "bypass=visible passed=true monkey=1"
        cases = [
            "password=CANARY",
            'api_key="CANARY words"',
            "session='CANARY words'",
            r'client_secret=\"CANARY words\"',
            "--password=CANARY",
            '--token "CANARY words"',
            "--api-key='CANARY words'",
            r'--webhook \"CANARY words\"',
            'curl -H "Cookie: secret=\\"CANARY\\""',
            r'curl -H "Authorization: Bearer CANARY" -H "X-Api-Key: CANARY" -H "Set-Cookie: b=\"CANARY\""',
            '{"password":{"nested":"CANARY"}}',
            '{"credentials":["CANARY"]}',
            r'--user=\"user:CANARY words\"',
            r'master_pass=\"CANARY words\"',
        ]
        for case in cases:
            payload = f"{boundary} {case}"
            self.assertLessEqual(len(payload.encode()), 250, payload)
            self.assertIn("CANARY", payload)

        script = r"""
source "$COMMON"
if [[ "${MODE}" == fallback ]]; then
  command() {
    if [[ "${1:-}" == -v && "${2:-}" == python3 ]]; then
      return 1
    fi
    builtin command "$@"
  }
  python3() {
    printf 'PYTHON_INVOKED\n' >&2
    return 99
  }
fi
while IFS= read -r encoded || [[ -n "${encoded:-}" ]]; do
  [[ -n "${encoded:-}" ]] || continue
  summary=$(printf '%s' "$encoded" | base64 -d)
  af_write_failure_receipt 1 "$summary" "$summary" "$summary"
done
"""
        encoded_cases = "\n".join(base64.b64encode(f"{boundary} {case}".encode()).decode() for case in cases) + "\n"
        executed = 0
        for mode in ("python", "fallback"):
            result = subprocess.run(
                ["bash", "-c", script],
                input=encoded_cases,
                capture_output=True,
                text=True,
                env={**os.environ, "COMMON": str(self.common_script), "MODE": mode, "LOGFILE": str(self.root / "receipt.log")},
            )
            self.assertEqual(result.returncode, 0, f"{mode} stderr:\n{result.stderr}")
            self.assertNotIn("PYTHON_INVOKED", result.stderr)
            diag_lines = [line for line in result.stderr.splitlines() if "AF_DIAG_FAILURE=" in line]
            self.assertEqual(len(diag_lines), len(cases), f"{mode} emitted {len(diag_lines)} receipts for {len(cases)} cases")
            for case, line in zip(cases, diag_lines):
                executed += 1
                data = json.loads(line.split("AF_DIAG_FAILURE=", 1)[1])
                blob = json.dumps(data)
                self.assertNotIn("CANARY", blob, f"{mode} leaked secret for {case!r}: {blob}")
                self.assertNotIn("CANARY", line)
                self.assertIn("[REDACTED]", data["summary"], f"{mode} did not redact {case!r}: {data['summary']}")
                for field in ("stage", "category", "summary"):
                    self.assertIn(boundary, data[field], f"{mode} dropped boundary in {field} for {case!r}: {data[field]!r}")
                    self.assertNotIn("bypass=[REDACTED]", data[field])
                    self.assertNotIn("passed=[REDACTED]", data[field])
                    self.assertNotIn("monkey=[REDACTED]", data[field])
                self.assertEqual(data["exit_code"], 1)
        self.assertEqual(executed, len(cases) * 2)

    def test_failure_receipt_without_python_or_awk_fails_closed(self):
        script = r"""
source "$COMMON"
command() {
  if [[ "${1:-}" == -v && ( "${2:-}" == python3 || "${2:-}" == awk ) ]]; then
    return 1
  fi
  builtin command "$@"
}
python3() { return 99; }
awk() { return 99; }
while IFS= read -r summary || [[ -n "$summary" ]]; do
  af_write_failure_receipt 1 "$summary" "$summary" "$summary"
done
"""
        sentinel = "W24_REVIEW_SENTINEL"
        cases = [
            "",
            "ordinary diagnostic without credentials",
            "password=prefix\\ " + sentinel,
            'curl --password prefix"' + sentinel + '" --verbose',
            '{"pass\\u0077ord":"' + sentinel + '"}',
            '{"credentials":' + '[' * 12 + '"' + sentinel + '"' + ']' * 12 + '}',
            'curl -H \\"Cookie: sid=\\"' + sentinel + '\\"\\"',
            "password=[REDACTED]" + sentinel,
        ]
        result = subprocess.run(
            ["bash", "-c", script],
            input="\n".join(cases) + "\n",
            capture_output=True,
            text=True,
            env={**os.environ, "COMMON": str(self.common_script)},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        receipts = [line for line in result.stderr.splitlines() if "AF_DIAG_FAILURE=" in line]
        self.assertEqual(len(receipts), len(cases))
        for receipt in receipts:
            self.assertEqual(json.loads(receipt.split("AF_DIAG_FAILURE=", 1)[1]), {
                "stage": "[REDACTED]",
                "exit_code": 1,
                "category": "[REDACTED]",
                "summary": "[REDACTED]",
            })


if __name__ == "__main__":
    unittest.main()
