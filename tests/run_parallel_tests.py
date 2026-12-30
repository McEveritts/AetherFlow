#!/usr/bin/env python3
"""Parallel unittest runner for tests/test_*.py preserving setUpClass/tearDownClass isolation.

Discovery imports every selected test module once, then each work unit runs in its own forked
child. A unit therefore gets a private process (environment, cwd, module globals) without paying
for a new interpreter and a second import. Test modules must stay free of import-time side effects
such as temporary directories or threads; those belong in setUpModule/setUpClass/setUp.
Where os.fork is missing, each unit runs in a new interpreter instead: slower, same results.
"""

import argparse
import concurrent.futures
import faulthandler
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from typing import IO, Dict, Iterator, List, NoReturn, Optional, Sequence, Tuple

ROOT = Path(__file__).resolve().parents[1]
TESTS_DIR = ROOT / "tests"
CHUNK_SIZE = 1
# Many times what the slowest unit needs, so that only one that hangs is ever stopped.
UNIT_SECONDS = 600

SPAWN_CODE = """
import sys
sys.path.insert(0, sys.argv[1])
import run_parallel_tests as runner
runner._add_import_paths()
runner._run_unit_and_exit(sys.argv[2:])
"""

# Longest units first, so one of them never starts last and holds up the whole run. This is only a
# scheduling hint: a missing, renamed, or out-of-date entry costs time, never correctness.
SLOWEST_UNITS: Tuple[str, ...] = (
    "test_network_installers.NetworkInstallerTests.test_tailscale_failure_propagation_and_private_auth_key_cleanup",
    "test_release_manager.ReleaseManagerTests.test_health_probe_accepts_rust_ready_body_and_keeps_units",
    "test_release_manager.ReleaseManagerTests.test_v4_provenance_verification_fails_closed_when_unattested",
    "test_update_channel_jellyfin.JellyfinUpdateChannelTests.test_fail_closed_on_armhf_bad_channel_bad_version_missing_key_digest_and_stable_fallback",
    "test_update_channel_servarr.ServarrUpdateChannelTests.test_channel_switch_receipts_and_downgrade_protection",
    "test_collabora_installer.CollaboraInstallerTests.test_wopi_wildcard_validation_rejects_hostname_only_and_unanchored_allow_all_variants",
    "test_update_channel_notifiarr.NotifiarrUpdateChannelTests",
    "test_kiwix_installer.TestKiwixInstaller.test_oci_hostile_layer_paths_rejected_and_setuid_stripped",
    "test_kiwix_installer.TestKiwixInstaller.test_oci_vs_tarball_crosscheck_and_md5_fail_closed",
    "test_collabora_installer.CollaboraInstallerTests.test_wopi_classifier_keeps_valid_bracket_and_pcre_quote_and_strips_alpha_allow_all",
    "test_gitlab_installer.GitLabInstallerTests.test_interrupted_migration_is_finished_by_the_next_run_and_never_downgraded",
    "test_release_manager.ReleaseManagerTests.test_deploy_refuses_symlinked_transcode_shim_and_parent_dir",
    "test_gitlab_installer.GitLabInstallerTests.test_update_waits_for_background_migrations",
    "test_release_manager.ReleaseManagerTests.test_rejected_rollback_snapshots_fail_without_restarting_writers",
    "test_update_channel_jellyfin.JellyfinUpdateChannelTests.test_channel_switch_nightly_to_stable_restores_main_and_allows_downgrade",
    "test_gitlab_installer.GitLabInstallerTests.test_long_update_stops_between_versions_and_resumes",
    "test_safe_restore_path_from_backup.SafeRestorePathFromBackupTests.test_restore_sigkill_preserves_data_writes_recovery_and_warns_next_runs",
    "test_kiwix_installer.TestKiwixInstaller.test_oci_whiteout_handling",
    "test_tailremote_installer.TailRemoteInstallerTests.test_changing_ports_moves_the_tailnet_handler",
    "test_tailremote_installer.TailRemoteInstallerTests.test_update_keeps_ports_and_handler_and_never_downgrades",
)


def _has_custom_class_fixture(cls: type) -> bool:
    for attr in ("setUpClass", "tearDownClass"):
        method = getattr(cls, attr, None)
        base = getattr(unittest.TestCase, attr, None)
        if getattr(method, "__func__", method) is not getattr(base, "__func__", base):
            return True
    return False


def _add_import_paths() -> None:
    sys.path.insert(0, str(TESTS_DIR))
    sys.path.insert(1, str(ROOT))


def discover_work_units(
    patterns: Sequence[str] = ("test_*.py",),
) -> Tuple[List[Tuple[List[str], int]], int]:
    _add_import_paths()
    by_class: Dict[str, Tuple[type, set[str]]] = {}
    errors: List[str] = []

    def walk(node: object) -> None:
        if isinstance(node, unittest.TestSuite):
            for child in node:
                walk(child)
        elif node.__class__.__name__ == "_FailedTest":
            errors.append(str(node))
        else:
            cls = node.__class__
            cls_id = f"{cls.__module__}.{cls.__qualname__}"
            method_name = getattr(node, "_testMethodName", "")
            full_id = f"{cls_id}.{method_name}"
            if cls_id not in by_class:
                by_class[cls_id] = (cls, set())
            by_class[cls_id][1].add(full_id)

    for pattern in patterns or ("test_*.py",):
        suite = unittest.defaultTestLoader.discover(str(TESTS_DIR), pattern=pattern)
        walk(suite)
    if errors:
        raise RuntimeError(f"Test discovery failed: {errors}")

    units: List[Tuple[List[str], int]] = []
    total_tests = 0
    for cls_id, (cls, method_set) in sorted(by_class.items()):
        methods = sorted(method_set)
        total_tests += len(methods)
        if _has_custom_class_fixture(cls) or len(methods) <= CHUNK_SIZE:
            units.append(([cls_id], len(methods)))
        else:
            for i in range(0, len(methods), CHUNK_SIZE):
                chunk = methods[i : i + CHUNK_SIZE]
                units.append((chunk, len(chunk)))

    units.sort(key=lambda item: (-item[1], item[0][0]))
    return units, total_tests


def schedule_key(unit: Tuple[List[str], int]) -> Tuple[int, int, str]:
    targets, count = unit
    label = targets[0]
    rank = SLOWEST_UNITS.index(label) if label in SLOWEST_UNITS else len(SLOWEST_UNITS)
    return rank, -count, label


def _run_unit_and_exit(targets: Sequence[str]) -> NoReturn:
    os.chdir(ROOT)
    # Without this, one hanging test holds up the whole run and nothing says which one it is.
    faulthandler.dump_traceback_later(UNIT_SECONDS, exit=True)
    suite = unittest.defaultTestLoader.loadTestsFromNames(targets)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    print(f"__PARALLEL_COUNT__={result.testsRun}", flush=True)
    # A normal exit rather than os._exit, so atexit hooks and temporary directory finalizers run.
    sys.exit(0 if result.wasSuccessful() else 1)


def _reported_count(output: str) -> int:
    ran = 0
    for line in output.splitlines():
        if line.startswith("__PARALLEL_COUNT__="):
            ran = int(line.split("=", 1)[1].strip())
    return ran


def run_units(
    units: Sequence[Tuple[List[str], int]], workers: int
) -> Iterator[Tuple[int, int, int, float, str]]:
    """Run each unit in its own process, `workers` at a time, yielding results as units finish."""
    return (_run_forked if hasattr(os, "fork") else _run_spawned)(units, workers)


def _run_spawned(
    units: Sequence[Tuple[List[str], int]], workers: int
) -> Iterator[Tuple[int, int, int, float, str]]:
    def run(idx: int) -> Tuple[int, int, int, float, str]:
        started = time.monotonic()
        proc = subprocess.run(
            [sys.executable, "-c", SPAWN_CODE, str(TESTS_DIR), *units[idx][0]],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            encoding="utf-8",
            errors="replace",
        )
        output = proc.stdout + proc.stderr
        return idx, proc.returncode, _reported_count(output), time.monotonic() - started, output

    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        futures = [pool.submit(run, idx) for idx in range(len(units))]
        for future in concurrent.futures.as_completed(futures):
            yield future.result()


def _run_forked(
    units: Sequence[Tuple[List[str], int]], workers: int
) -> Iterator[Tuple[int, int, int, float, str]]:
    parent = os.getpid()
    pending = iter(enumerate(units))
    running: Dict[int, Tuple[int, float, IO[bytes], IO[bytes]]] = {}

    def start_next() -> None:
        entry = next(pending, None)
        if entry is None:
            return
        idx, (targets, _) = entry
        stdout, stderr = tempfile.TemporaryFile(), tempfile.TemporaryFile()
        sys.stdout.flush()
        sys.stderr.flush()
        started = time.monotonic()
        pid = os.fork()
        if pid == 0:
            os.dup2(stdout.fileno(), 1)
            os.dup2(stderr.fileno(), 2)
            _run_unit_and_exit(targets)
        running[pid] = (idx, started, stdout, stderr)

    try:
        for _ in range(workers):
            start_next()
        while running:
            pid, status = os.wait()
            if pid not in running:
                continue
            idx, started, stdout, stderr = running.pop(pid)
            elapsed = time.monotonic() - started
            start_next()
            output = ""
            for stream in (stdout, stderr):
                with stream:
                    stream.seek(0)
                    output += stream.read().decode("utf-8", errors="replace")
            yield idx, os.waitstatus_to_exitcode(status), _reported_count(output), elapsed, output
    finally:
        # Only reached with children left when the parent is interrupted. The children share its
        # terminal and so were interrupted too; let them finish cleaning up. A child unwinding
        # through this frame on its way out has nothing of its own to wait for.
        if os.getpid() == parent:
            for pid in running:
                os.waitpid(pid, 0)


def parse_shard(spec: str) -> Tuple[int, int]:
    parts = spec.strip().split("/")
    if len(parts) != 2:
        raise ValueError(f"Invalid shard specification {spec!r}; expected '<index>/<total>' (1-based).")
    try:
        shard_index = int(parts[0])
        shard_total = int(parts[1])
    except ValueError as exc:
        raise ValueError(f"Invalid shard specification {spec!r}; expected integer '<index>/<total>'.") from exc
    if shard_total < 1 or shard_index < 1 or shard_index > shard_total:
        raise ValueError(
            f"Invalid shard specification {spec!r}; require 1 <= index <= total (got {shard_index}/{shard_total})."
        )
    return shard_index, shard_total


def select_shard_units(
    units: Sequence[Tuple[List[str], int]],
    shard_index: int,
    shard_total: int,
) -> Tuple[List[Tuple[List[str], int]], int]:
    if shard_total < 1 or shard_index < 1 or shard_index > shard_total:
        raise ValueError(f"Invalid shard range {shard_index}/{shard_total}")
    if shard_total == 1:
        selected = list(units)
        return selected, sum(count for _, count in selected)

    # Group work units by module so bash-heavy installer suites are spread evenly
    # across every shard rather than clustering into a single straggler shard.
    by_module: Dict[str, List[Tuple[List[str], int]]] = {}
    for targets, count in units:
        module_name = targets[0].split(".", 1)[0]
        by_module.setdefault(module_name, []).append((targets, count))

    ordered_modules = sorted(
        by_module.items(),
        key=lambda item: (-sum(count for _, count in item[1]), item[0]),
    )

    shards: List[List[Tuple[List[str], int]]] = [[] for _ in range(shard_total)]
    shard_loads = [0] * shard_total
    for _, module_units in ordered_modules:
        module_units.sort(key=lambda item: (-item[1], item[0][0]))
        module_loads = [0] * shard_total
        for targets, count in module_units:
            target_shard = min(
                range(shard_total),
                key=lambda idx: (module_loads[idx], shard_loads[idx], idx),
            )
            shards[target_shard].append((targets, count))
            module_loads[target_shard] += count
            shard_loads[target_shard] += count

    selected = sorted(shards[shard_index - 1], key=lambda item: (-item[1], item[0][0]))
    return selected, shard_loads[shard_index - 1]


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Parallel unittest runner for tests/test_*.py")
    parser.add_argument(
        "--shard",
        default=os.environ.get("AF_TEST_SHARD", ""),
        help="Optional 1-based shard selector '<index>/<total>' (e.g. 1/4) to run a deterministic balanced partition.",
    )
    parser.add_argument(
        "-p",
        "--pattern",
        action="append",
        dest="patterns",
        help="Optional unittest filename pattern(s) under tests/ (repeatable; defaults to 'test_*.py').",
    )
    args = parser.parse_args(argv)

    patterns = tuple(args.patterns) if args.patterns else ("test_*.py",)
    units, discovered_total = discover_work_units(patterns=patterns)
    shard_label = ""
    if args.shard:
        shard_index, shard_total = parse_shard(args.shard)
        units, expected_total = select_shard_units(units, shard_index, shard_total)
        shard_label = f" [shard {shard_index}/{shard_total} of {discovered_total} total]"
    else:
        expected_total = discovered_total

    if not units:
        print(f"[PASS] No tests assigned{shard_label}.", flush=True)
        return 0

    cpus = os.cpu_count() or 4
    default_workers = min(max(cpus * 2, 4), 12)
    workers = int(os.environ.get("AF_TEST_WORKERS", str(default_workers)))
    workers = max(1, min(workers, len(units)))

    # Dynamic work-stealing: start each work unit individually (longest first)
    # so a free worker immediately picks up the next unit instead of idling behind
    # a slow static bucket.
    scheduled_units = sorted(units, key=schedule_key)
    print(
        f"[run_parallel_tests] Running {expected_total} tests across {len(scheduled_units)} dynamic work units"
        f"{shard_label} using {workers} parallel workers",
        flush=True,
    )

    t0 = time.monotonic()
    total_ran = 0
    failed_units: List[Tuple[int, str, int, str]] = []
    unit_timings: List[Tuple[float, int, str]] = []

    for idx, rc, ran, elapsed, output in run_units(scheduled_units, workers):
        label = scheduled_units[idx][0][0]
        total_ran += ran
        unit_timings.append((elapsed, ran, label))
        if rc != 0:
            print(f"[unit {idx}] FAIL(rc={rc}): {label} ({ran} tests in {elapsed:.1f}s)", flush=True)
            failed_units.append((idx, label, rc, output))

    wall = time.monotonic() - t0
    if failed_units:
        for idx, label, rc, output in failed_units:
            print(
                f"\n================ UNIT {idx} ({label}) FAILURE OUTPUT (rc={rc}) ================",
                file=sys.stderr,
            )
            print(output, file=sys.stderr)
        return 1

    if total_ran != expected_total:
        print(
            f"[FAIL] Expected {expected_total} tests to run{shard_label}, but workers reported {total_ran}",
            file=sys.stderr,
        )
        return 1

    slowest = sorted(unit_timings, reverse=True)[:5]
    slowest_summary = ", ".join(f"{label}={elapsed:.1f}s({ran})" for elapsed, ran, label in slowest)
    print(
        f"[PASS] All {total_ran} tests passed{shard_label} in {wall:.1f}s across {workers} workers "
        f"(slowest units: {slowest_summary}).",
        flush=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
